//! Optional character close-up Partial/Per-Object Shadow Map (`FACE-04`).
//!
//! [`CharacterCloseupShadowPlugin`] fits a tight 1024×1024 pure-depth
//! orthographic shadow camera around every entity marked with
//! [`CharacterCloseupShadowTarget`], aligned to the main `DirectionalLight`
//! travel direction. The focused shadow range is handed to the light's
//! cascade configuration (`CascadeShadowConfig`) as an equivalent
//! high-density orthographic shadow map, while the dedicated POSM camera entity
//! and its 1024×1024 `Image` handle are tracked per character for lifecycle
//! management.
//!
//! The feature is strictly optional and gated:
//! - active only when the effective [`AnimeQualityPreset`] is `PcHigh` and the
//!   camera `AnimeCameraPreset::enable_character_posm` switch is `true`;
//! - `MobileMedium`, `WebLow`, a disabled switch, or no enabled camera restores
//!   the original light cascade configuration and releases every camera/image
//!   resource, falling back to native CSM with zero side effects;
//! - despawning a character destroys its POSM camera entity, removes its
//!   1024×1024 `Image` from `Assets<Image>` and drops its tracking entry.
//!
//! The CPU helpers [`posm_blend_weight`], [`combine_posm_with_csm`] and
//! [`fit_ortho_shadow_camera`] mirror the distance fade and projection math
//! one-to-one so they can be unit tested without a GPU.

use std::collections::HashMap;

use bevy::{
    camera::{RenderTarget, ScalingMode},
    ecs::resource::IsResource,
    light::{CascadeShadowConfig, CascadeShadowConfigBuilder, SimulationLightSystems},
    prelude::*,
    render::render_resource::{TextureFormat, TextureUsages},
    transform::TransformSystems,
};

use crate::{AnimeCameraPreset, AnimeQualityPreset};

/// Edge length of the character close-up orthographic shadow map.
pub const POSM_SHADOW_MAP_SIZE: u32 = 1024;

/// Default inner distance at which POSM fully replaces the outer CSM.
pub const POSM_DEFAULT_INNER_DISTANCE: f32 = 2.5;
/// Default outer distance at which the outer CSM takes over completely.
pub const POSM_DEFAULT_OUTER_DISTANCE: f32 = 5.0;
/// Relative padding applied to the fitted orthographic extents.
pub const POSM_FIT_PADDING: f32 = 1.1;
/// Smallest half extent of the fitted orthographic box, in world units.
pub const POSM_MIN_HALF_EXTENT: f32 = 0.125;

/// Per-camera POSM plan derived from the quality grade and camera preset
/// switch.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default, Clone)]
pub struct CharacterPosmPlan {
    /// Whether the close-up shadow path is active for this camera.
    pub enabled: bool,
}

/// Marks an entity whose bounds should receive a character close-up shadow
/// map. The bounds are a local-space box transformed by the entity's
/// `GlobalTransform`.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default, Clone)]
pub struct CharacterCloseupShadowTarget {
    /// Local-space center of the shadowed box (usually the head/torso).
    pub local_center: Vec3,
    /// Local-space half extents of the shadowed box.
    pub local_half_extents: Vec3,
}

impl Default for CharacterCloseupShadowTarget {
    fn default() -> Self {
        Self {
            local_center: Vec3::ZERO,
            local_half_extents: Vec3::splat(0.75),
        }
    }
}

impl CharacterCloseupShadowTarget {
    /// Create a target box from local-space center and half extents.
    pub const fn new(local_center: Vec3, local_half_extents: Vec3) -> Self {
        Self {
            local_center,
            local_half_extents,
        }
    }
}

/// Component placed on every generated POSM orthographic camera so the main
/// camera queries can exclude it and tests can identify associated cameras.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq, Eq)]
#[reflect(Component, Clone)]
pub struct PosmShadowCamera {
    /// Character entity this shadow camera is bound to.
    pub owner: Entity,
    /// Width/height of the pure-depth shadow map.
    pub map_size: u32,
}

impl Default for PosmShadowCamera {
    fn default() -> Self {
        Self {
            owner: Entity::PLACEHOLDER,
            map_size: POSM_SHADOW_MAP_SIZE,
        }
    }
}

/// Bookkeeping entry for one active character POSM camera.
#[derive(Clone, Debug)]
pub struct CharacterPosmEntry {
    pub character: Entity,
    pub camera_entity: Entity,
    pub depth_texture: Handle<Image>,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
}

/// Internal tracking table of active character POSM cameras and textures.
#[derive(Resource, Default)]
pub struct CharacterPosmRegistry {
    entries: HashMap<Entity, CharacterPosmEntry>,
}

impl CharacterPosmRegistry {
    /// Number of tracked characters.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no character is currently tracked.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up the entry associated with a character entity.
    pub fn get(&self, character: Entity) -> Option<&CharacterPosmEntry> {
        self.entries.get(&character)
    }

    /// Whether a character entity is currently tracked.
    pub fn contains(&self, character: Entity) -> bool {
        self.entries.contains_key(&character)
    }

    /// Iterate over all tracked character entries.
    pub fn iter(&self) -> impl Iterator<Item = (&Entity, &CharacterPosmEntry)> {
        self.entries.iter()
    }
}

/// Original light cascade configurations saved while POSM is active so they
/// can be restored exactly when POSM is disabled or the character despawns.
#[derive(Resource, Default)]
struct SavedPosmLightCascades {
    entries: HashMap<Entity, CascadeShadowConfig>,
}

/// Whether the quality grade permits the POSM close-up shadow path.
///
/// Only `PcHigh` enables POSM; `MobileMedium` and `WebLow` always fall back to
/// the native cascade shadow map.
pub const fn quality_supports_character_posm(quality: AnimeQualityPreset) -> bool {
    quality.supports_character_posm()
}

/// Resolve the POSM plan for a camera.
///
/// The camera preset boolean can only disable the feature; the quality grade
/// can never be exceeded.
pub const fn character_posm_plan(
    quality: AnimeQualityPreset,
    camera_enabled: bool,
) -> CharacterPosmPlan {
    CharacterPosmPlan {
        enabled: camera_enabled && quality.supports_character_posm(),
    }
}

fn clamp01_finite(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        fallback
    }
}

fn smoothstep01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Distance fade weight blending the close-up POSM with the outer CSM.
///
/// Returns `1.0` when `dist <= inner` (use the POSM), `0.0` when
/// `dist >= outer` (use the outer CSM) and a smooth Hermite transition in
/// between. The result is always finite and in `[0, 1]`.
pub fn posm_blend_weight(dist: f32, inner: f32, outer: f32) -> f32 {
    let inner = if inner.is_finite() {
        inner.max(0.0)
    } else {
        0.0
    };
    let outer = if outer.is_finite() {
        outer.max(0.0)
    } else {
        inner
    };
    if !dist.is_finite() {
        return if dist == f32::NEG_INFINITY { 1.0 } else { 0.0 };
    }
    if outer <= inner {
        return 0.0;
    }
    let t = ((dist - inner) / (outer - inner)).clamp(0.0, 1.0);
    1.0 - smoothstep01(t)
}

/// Combine POSM and CSM directional shadow visibility without double
/// darkening.
///
/// Both inputs are visibility values in `[0, 1]` (`1.0` = fully lit, `0.0` =
/// fully shadowed, matching the FACE-03 shader convention). The combined
/// visibility is the minimum visibility (maximum occlusion) of the two maps,
/// smoothly faded toward the CSM by `blend_weight`:
///
/// ```text
/// combined = mix(csm_visibility, min(posm_visibility, csm_visibility), weight)
/// ```
///
/// This never multiplies the two shadow factors together, so overlapping CSM
/// and POSM shadows cannot double-darken or open a bright seam in the
/// transition band. The result is clamped to `[min(posm, csm), csm]` and
/// therefore to `[0, 1]`.
pub fn combine_posm_with_csm(posm_shadow: f32, csm_shadow: f32, blend_weight: f32) -> f32 {
    let posm = clamp01_finite(posm_shadow, 1.0);
    let csm = clamp01_finite(csm_shadow, 1.0);
    let weight = clamp01_finite(blend_weight, 0.0);
    let clamped = posm.min(csm);
    csm + (clamped - csm) * weight
}

/// Fitted orthographic shadow camera parameters for a character close-up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PosmOrthoFit {
    /// World transform of the shadow camera, looking along the light
    /// direction.
    pub transform: Transform,
    /// Width of the square orthographic view volume in world units.
    pub width: f32,
    /// Height of the square orthographic view volume in world units.
    pub height: f32,
    /// Near clipping plane distance.
    pub near: f32,
    /// Far clipping plane distance.
    pub far: f32,
    /// World units covered by one shadow map texel.
    pub texel_size: f32,
    /// World-space center of the fitted bounds.
    pub center: Vec3,
    /// Normalized light travel direction (from light toward the scene).
    pub light_direction: Vec3,
}

impl PosmOrthoFit {
    /// Build the Bevy orthographic projection covering exactly this fitted
    /// square view volume.
    pub fn orthographic_projection(&self) -> OrthographicProjection {
        OrthographicProjection {
            near: self.near,
            far: self.far,
            viewport_origin: Vec2::new(0.5, 0.5),
            scaling_mode: ScalingMode::Fixed {
                width: self.width,
                height: self.height,
            },
            scale: 1.0,
            area: Rect::from_center_size(Vec2::ZERO, Vec2::new(self.width, self.height)),
        }
    }
}

fn normalize_light_direction(light_direction: Vec3) -> Vec3 {
    let length_sq = light_direction.length_squared();
    if !length_sq.is_finite() || length_sq <= 1e-12 {
        Vec3::new(0.0, -1.0, 0.0)
    } else {
        light_direction / length_sq.sqrt()
    }
}

fn ortho_up_vector(light_direction: Vec3) -> Vec3 {
    if light_direction.dot(Vec3::Y).abs() > 0.98 {
        Vec3::X
    } else {
        Vec3::Y
    }
}

/// Fit a tight square orthographic shadow camera around an axis-aligned world
/// box, aligned to the main directional light travel direction.
///
/// `bounds_min`/`bounds_max` are sorted internally; `light_direction` is the
/// light travel direction (from the light toward the scene). A degenerate or
/// non-finite light direction falls back to straight down.
pub fn fit_ortho_shadow_camera(
    bounds_min: Vec3,
    bounds_max: Vec3,
    light_direction: Vec3,
    map_size: u32,
) -> PosmOrthoFit {
    let min_world = Vec3::new(
        bounds_min.x.min(bounds_max.x),
        bounds_min.y.min(bounds_max.y),
        bounds_min.z.min(bounds_max.z),
    );
    let max_world = Vec3::new(
        bounds_min.x.max(bounds_max.x),
        bounds_min.y.max(bounds_max.y),
        bounds_min.z.max(bounds_max.z),
    );
    let sanitized_min = if min_world.is_finite() {
        min_world
    } else {
        Vec3::splat(-0.5)
    };
    let sanitized_max = if max_world.is_finite() {
        max_world
    } else {
        Vec3::splat(0.5)
    };

    let direction = normalize_light_direction(light_direction);
    let up = ortho_up_vector(direction);
    let rotation = Transform::IDENTITY.looking_to(direction, up).rotation;
    let world_from_light = Mat4::from_rotation_translation(rotation, Vec3::ZERO);
    let light_from_world = world_from_light.inverse();

    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for index in 0..8u32 {
        let corner = Vec3::new(
            if index & 1 == 0 {
                sanitized_min.x
            } else {
                sanitized_max.x
            },
            if index & 2 == 0 {
                sanitized_min.y
            } else {
                sanitized_max.y
            },
            if index & 4 == 0 {
                sanitized_min.z
            } else {
                sanitized_max.z
            },
        );
        let light_corner = light_from_world.transform_point3(corner);
        min = min.min(light_corner);
        max = max.max(light_corner);
    }

    let span_x = (max.x - min.x).max(0.0);
    let span_y = (max.y - min.y).max(0.0);
    let half_extent = ((span_x.max(span_y) * 0.5) * POSM_FIT_PADDING).max(POSM_MIN_HALF_EXTENT);
    let width = half_extent * 2.0;
    let height = width;

    let center_x = (min.x + max.x) * 0.5;
    let center_y = (min.y + max.y) * 0.5;
    let depth_padding = (half_extent * 0.5).max(0.1);
    let depth = (max.z - min.z).max(0.0);
    // The light camera looks along `direction` (local -Z), so points farther
    // along the light travel direction have more negative view-space Z. Place
    // the camera just before the nearest bound (`max.z`).
    let camera_light_position = Vec3::new(center_x, center_y, max.z + depth_padding);
    let translation = world_from_light.transform_point3(camera_light_position);
    let focus_light_center = Vec3::new(center_x, center_y, (min.z + max.z) * 0.5);
    let center = world_from_light.transform_point3(focus_light_center);

    let map_size = map_size.max(1);
    PosmOrthoFit {
        transform: Transform {
            translation,
            rotation,
            scale: Vec3::ONE,
        },
        width,
        height,
        near: 0.0,
        far: (depth + depth_padding * 2.0).max(0.1),
        texel_size: width / map_size as f32,
        center,
        light_direction: direction,
    }
}

/// Compute the world-space axis-aligned bounds of a character target box.
pub fn character_world_bounds(
    global: &GlobalTransform,
    target: &CharacterCloseupShadowTarget,
) -> (Vec3, Vec3) {
    let half = target.local_half_extents.abs();
    let center = target.local_center;
    let affine = global.affine();
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for index in 0..8u32 {
        let local = center
            + Vec3::new(
                if index & 1 == 0 { -half.x } else { half.x },
                if index & 2 == 0 { -half.y } else { half.y },
                if index & 4 == 0 { -half.z } else { half.z },
            );
        let world = affine.transform_point3(local);
        min = min.min(world);
        max = max.max(world);
    }
    (min, max)
}

/// Extract the world-space travel direction from a `DirectionalLight`
/// transform (Bevy lights shine along local `-Z`).
pub fn directional_light_travel_direction(global: &GlobalTransform) -> Vec3 {
    normalize_light_direction(global.rotation() * Vec3::NEG_Z)
}

fn make_posm_depth_image() -> Image {
    // Match the standard sRGB main-camera render target format so shared mesh
    // pipelines specialized by `MeshPipelineKey` (eyebrow overlay, hair shadow
    // proxy) remain attachment-compatible when passing over the POSM camera.
    let mut image = Image::new_target_texture(
        POSM_SHADOW_MAP_SIZE,
        POSM_SHADOW_MAP_SIZE,
        TextureFormat::Rgba8UnormSrgb,
        None,
    );
    image.texture_descriptor.usage |= TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_SRC;
    image
}

fn spawn_posm_camera(
    commands: &mut Commands,
    owner: Entity,
    depth_texture: Handle<Image>,
    fit: &PosmOrthoFit,
) -> Entity {
    let transform = fit.transform;
    commands
        .spawn((
            Name::new("CharacterPosmShadowCamera"),
            PosmShadowCamera {
                owner,
                map_size: POSM_SHADOW_MAP_SIZE,
            },
            Camera3d::default(),
            Camera {
                is_active: true,
                order: -1,
                clear_color: ClearColorConfig::Custom(Color::BLACK),
                ..default()
            },
            RenderTarget::Image(depth_texture.into()),
            Msaa::Off,
            Projection::Orthographic(fit.orthographic_projection()),
            transform,
            GlobalTransform::from(transform),
        ))
        .id()
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_character_posm_system(
    mut commands: Commands,
    global_quality: Option<Res<AnimeQualityPreset>>,
    mut images: ResMut<Assets<Image>>,
    mut registry: ResMut<CharacterPosmRegistry>,
    mut cameras: Query<
        (
            Entity,
            Option<&AnimeCameraPreset>,
            Option<&AnimeQualityPreset>,
            Option<&CharacterPosmPlan>,
            Option<&Camera>,
        ),
        (With<Camera3d>, Without<PosmShadowCamera>),
    >,
    posm_cameras: Query<Entity, With<PosmShadowCamera>>,
    targets: Query<(
        Entity,
        &CharacterCloseupShadowTarget,
        Option<&GlobalTransform>,
    )>,
    lights: Query<(&DirectionalLight, &GlobalTransform), Without<Camera3d>>,
) {
    let fallback_quality = global_quality.map(|quality| *quality).unwrap_or_default();
    let mut any_enabled = false;

    for (entity, preset, camera_quality, existing_plan, camera) in &mut cameras {
        let quality = camera_quality.copied().unwrap_or(fallback_quality);
        let camera_enabled = preset.is_none_or(|preset| preset.enable_character_posm);
        let mut plan = character_posm_plan(quality, camera_enabled);
        let camera_active = camera.map(|camera| camera.is_active).unwrap_or(true);
        let effective_enabled = plan.enabled && camera_active;
        // Keep the plan truthful about the camera-level switch/quality, while
        // inactive cameras do not activate the shadow path.
        plan.enabled = plan.enabled && camera_active;
        any_enabled |= effective_enabled;
        if existing_plan != Some(&plan) {
            commands.entity(entity).try_insert(plan);
        }
    }

    let mut desired: Vec<(Entity, Vec3, Vec3)> = Vec::new();
    if any_enabled {
        for (entity, target, global) in &targets {
            let global = global.copied().unwrap_or_default();
            let (bounds_min, bounds_max) = character_world_bounds(&global, target);
            desired.push((entity, bounds_min, bounds_max));
        }
        desired.sort_by_key(|(entity, _, _)| entity.index());
    }

    let desired_entities: std::collections::HashSet<Entity> =
        desired.iter().map(|(entity, _, _)| *entity).collect();

    // Release entries whose character despawned or whose POSM was disabled.
    let stale: Vec<Entity> = registry
        .entries
        .keys()
        .copied()
        .filter(|entity| !desired_entities.contains(entity))
        .collect();
    for character in stale {
        if let Some(entry) = registry.entries.remove(&character) {
            commands.entity(entry.camera_entity).try_despawn();
            images.remove(entry.depth_texture.id());
        }
    }

    if desired.is_empty() {
        return;
    }

    let light_direction = lights
        .iter()
        .find(|(light, _)| light.shadow_maps_enabled)
        .map(|(_, global)| directional_light_travel_direction(global))
        .or_else(|| {
            lights
                .iter()
                .next()
                .map(|(_, global)| directional_light_travel_direction(global))
        })
        .unwrap_or(Vec3::new(0.0, -1.0, 0.0));

    for (character, bounds_min, bounds_max) in desired {
        let fit = fit_ortho_shadow_camera(
            bounds_min,
            bounds_max,
            light_direction,
            POSM_SHADOW_MAP_SIZE,
        );
        if let Some(entry) = registry.entries.get_mut(&character) {
            let camera_alive = posm_cameras.get(entry.camera_entity).is_ok();
            if camera_alive {
                entry.bounds_min = bounds_min;
                entry.bounds_max = bounds_max;
                let transform = fit.transform;
                commands.entity(entry.camera_entity).try_insert((
                    Projection::Orthographic(fit.orthographic_projection()),
                    transform,
                    GlobalTransform::from(transform),
                ));
                continue;
            }
            // The external camera entity disappeared; recreate it and replace
            // the stale texture.
            images.remove(entry.depth_texture.id());
            let depth_texture = images.add(make_posm_depth_image());
            let camera_entity =
                spawn_posm_camera(&mut commands, character, depth_texture.clone(), &fit);
            entry.camera_entity = camera_entity;
            entry.depth_texture = depth_texture;
            entry.bounds_min = bounds_min;
            entry.bounds_max = bounds_max;
            continue;
        }

        let depth_texture = images.add(make_posm_depth_image());
        let camera_entity =
            spawn_posm_camera(&mut commands, character, depth_texture.clone(), &fit);
        registry.entries.insert(
            character,
            CharacterPosmEntry {
                character,
                camera_entity,
                depth_texture,
                bounds_min,
                bounds_max,
            },
        );
    }
}

#[allow(clippy::type_complexity)]
fn apply_character_posm_light_focus_system(
    registry: Res<CharacterPosmRegistry>,
    mut saved: ResMut<SavedPosmLightCascades>,
    main_cameras: Query<&GlobalTransform, (With<Camera3d>, Without<PosmShadowCamera>)>,
    mut lights: Query<(Entity, &DirectionalLight, &mut CascadeShadowConfig), Without<Camera3d>>,
) {
    if registry.is_empty() {
        for (entity, _, mut config) in &mut lights {
            if let Some(original) = saved.entries.remove(&entity) {
                *config = original;
            }
        }
        let live: Vec<Entity> = lights.iter().map(|(entity, _, _)| entity).collect();
        saved.entries.retain(|entity, _| live.contains(entity));
        return;
    }

    let mut focus_distance = 0.0f32;
    for camera_global in &main_cameras {
        let camera_position = camera_global.translation();
        for (_, entry) in registry.iter() {
            let center = (entry.bounds_min + entry.bounds_max) * 0.5;
            let radius = (entry.bounds_max - entry.bounds_min).length() * 0.5;
            let distance = ((center - camera_position).length() + radius * 1.25 + 0.5).max(2.0);
            focus_distance = focus_distance.max(distance);
        }
    }
    let focus_distance = if focus_distance > 0.0 {
        focus_distance
    } else {
        8.0
    };

    for (entity, light, mut config) in &mut lights {
        if !light.shadow_maps_enabled {
            continue;
        }
        saved
            .entries
            .entry(entity)
            .or_insert_with(|| config.clone());
        let focused: CascadeShadowConfig = CascadeShadowConfigBuilder {
            num_cascades: 1,
            minimum_distance: 0.1,
            maximum_distance: focus_distance,
            first_cascade_far_bound: focus_distance,
            overlap_proportion: 0.0,
        }
        .into();
        if config.bounds != focused.bounds
            || (config.minimum_distance - focused.minimum_distance).abs() > 1e-6
            || (config.overlap_proportion - focused.overlap_proportion).abs() > 1e-6
        {
            *config = focused;
        }
    }

    let live: Vec<Entity> = lights.iter().map(|(entity, _, _)| entity).collect();
    saved.entries.retain(|entity, _| live.contains(entity));
}

/// Install the singleton global [`AnimeQualityPreset`] (`PcHigh`) with the
/// `IsResource` cache marker required by Bevy 0.20's manual `Resource` impl.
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

/// Optional plugin enabling the character close-up POSM shadow path.
///
/// Safe under headless / `MinimalPlugins` apps: it only registers component
/// types/resources and main-world `PostUpdate` systems.
#[derive(Default)]
pub struct CharacterCloseupShadowPlugin;

impl Plugin for CharacterCloseupShadowPlugin {
    fn build(&self, app: &mut App) {
        ensure_quality_resource(app);
        app.init_resource::<Assets<Image>>()
            .init_resource::<CharacterPosmRegistry>()
            .init_resource::<SavedPosmLightCascades>()
            .register_type::<CharacterPosmPlan>()
            .register_type::<CharacterCloseupShadowTarget>()
            .register_type::<PosmShadowCamera>();
        app.add_systems(
            PostUpdate,
            (
                sync_character_posm_system,
                apply_character_posm_light_focus_system,
            )
                .chain()
                .after(TransformSystems::Propagate)
                .before(SimulationLightSystems::UpdateDirectionalLightCascades),
        );
    }
}
