//! `ContactShadows` integration and facial self-shadow masking (`FACE-03`).
//!
//! [`AnimeContactShadowPlugin`] wires Bevy's screen-space [`ContactShadows`]
//! camera component and per-light `contact_shadows_enabled` switches to the
//! frozen [`AnimeCameraPreset::enable_contact_shadows`] switch and the
//! [`AnimeQualityPreset`] matrix (`PcHigh` / `MobileMedium` enabled, `WebLow`
//! disabled). Disabling the feature removes `ContactShadows` from every camera
//! and turns off `contact_shadows_enabled` on all lights so there is no
//! residual GPU cost or visual effect.
//!
//! The same plugin masks the character's own meshes from shadow-map casting
//! (`NotShadowCaster`) so the skull/hair/body cannot pollute the clean FaceSDF
//! and screen-space bang shadows. External `StandardMaterial` scene geometry
//! (buildings, trees) still casts directional shadows, which the face branch of
//! `src/shaders/anime_material.wesl` samples independently. The CPU reference
//! helpers in this module mirror the shader constants/formulas one-to-one so
//! the double-darkening floor can be unit tested without a GPU.

use bevy::{ecs::resource::IsResource, light::NotShadowCaster, pbr::ContactShadows, prelude::*};

use crate::{AnimeCameraPreset, AnimeCharacterMaterial, AnimeHairPart, AnimeQualityPreset};

/// Install the singleton global [`AnimeQualityPreset`] (`PcHigh`) with the
/// `IsResource` cache marker required by Bevy 0.20's manual `Resource` impl.
///
/// Mirrors `src/outline/edge_light.rs::ensure_quality_resource` so the plugin
/// is self-contained and later `insert_resource` calls update the right entity.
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

/// Minimum final multiplier applied to a face pixel when an external scene
/// shadow (CSM or contact shadow) covers it.
///
/// Mirrors `FACE_SHADOW_MIN_MULTIPLIER` in `src/shaders/anime_material.wesl`.
pub const FACE_SHADOW_MIN_MULTIPLIER: f32 = 0.45;

/// Maximum extra darkening an external scene shadow may apply on a face pixel
/// (`1.0 - FACE_SHADOW_MIN_MULTIPLIER`).
pub const FACE_SHADOW_MAX_DARKENING: f32 = 1.0 - FACE_SHADOW_MIN_MULTIPLIER;

/// Minimum multiplier applied to non-face anime surfaces under a contact
/// shadow.
pub const CONTACT_SHADOW_MIN_MULTIPLIER: f32 = 0.55;

/// Per-camera contact-shadow resolution derived from the quality grade and the
/// camera preset switch.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default, Clone)]
pub struct ContactShadowPlan {
    /// Whether `ContactShadows` and light contact shadows are active.
    pub enabled: bool,
}

/// Whether the quality grade permits contact shadows (`PcHigh` /
/// `MobileMedium` yes, `WebLow` no).
pub const fn quality_supports_contact_shadows(quality: AnimeQualityPreset) -> bool {
    quality.supports_contact_shadows()
}

/// Resolve the contact-shadow plan for a camera.
///
/// The camera preset boolean can only disable the feature; the quality grade
/// can never be exceeded.
pub const fn contact_shadow_plan(
    quality: AnimeQualityPreset,
    camera_enabled: bool,
) -> ContactShadowPlan {
    ContactShadowPlan {
        enabled: camera_enabled && quality.supports_contact_shadows(),
    }
}

fn finite_saturate(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// CPU reference for the face scene-shadow multiplier (prevents double
/// darkening and ensures a non-black floor).
///
/// * `face_sdf_shadow` — FaceSDF shadow weight in `[0, 1]`.
/// * `hair_shadow` — screen-space bang shadow factor in `[0, 1]`.
/// * `scene_shadow` — external scene shadow amount in `[0, 1]` (`0` = fully
///   lit, `1` = fully covered by a CSM/contact shadow).
///
/// The allowed extra darkening shrinks as the existing face/hair shadow grows,
/// so a face already pushed into shadow by FaceSDF/bangs is not multiplied down
/// to black again. The result is always within
/// `[FACE_SHADOW_MIN_MULTIPLIER, 1.0]` and equals `1.0` when `scene_shadow` is
/// zero.
pub fn face_scene_shadow_multiplier(
    face_sdf_shadow: f32,
    hair_shadow: f32,
    scene_shadow: f32,
) -> f32 {
    let existing_shadow = finite_saturate(face_sdf_shadow).max(finite_saturate(hair_shadow));
    let scene = finite_saturate(scene_shadow);
    let allowed_darkening = FACE_SHADOW_MAX_DARKENING * (1.0 - existing_shadow);
    1.0 - scene * allowed_darkening
}

/// CPU reference for the contact-shadow multiplier on non-face anime surfaces.
///
/// `contact_visibility` is the raymarch visibility (`1` = lit, `0` = hit).
/// The result stays within `[CONTACT_SHADOW_MIN_MULTIPLIER, 1.0]`.
pub fn contact_shadow_multiplier(contact_visibility: f32) -> f32 {
    let visibility = if contact_visibility.is_finite() {
        contact_visibility.clamp(0.0, 1.0)
    } else {
        1.0
    };
    CONTACT_SHADOW_MIN_MULTIPLIER + (1.0 - CONTACT_SHADOW_MIN_MULTIPLIER) * visibility
}

/// Synchronizes `ContactShadows` on cameras and `contact_shadows_enabled` on
/// lights with the camera preset switch and quality grade.
#[allow(clippy::type_complexity)]
fn apply_contact_shadow_plan_system(
    mut commands: Commands,
    global_quality: Option<Res<AnimeQualityPreset>>,
    mut cameras: Query<
        (
            Entity,
            Option<&AnimeCameraPreset>,
            Option<&AnimeQualityPreset>,
            Option<&ContactShadowPlan>,
            Has<ContactShadows>,
        ),
        With<Camera3d>,
    >,
    mut directional_lights: Query<&mut DirectionalLight>,
    mut point_lights: Query<&mut PointLight>,
    mut spot_lights: Query<&mut SpotLight>,
) {
    let fallback_quality = global_quality.map(|q| *q).unwrap_or_default();
    let mut any_camera = false;
    let mut any_enabled = false;

    for (entity, preset, camera_quality, existing_plan, has_contact_shadows) in &mut cameras {
        any_camera = true;
        let quality = camera_quality.copied().unwrap_or(fallback_quality);
        let camera_enabled = preset.is_none_or(|preset| preset.enable_contact_shadows);
        let plan = contact_shadow_plan(quality, camera_enabled);
        any_enabled |= plan.enabled;

        let mut entity_commands = commands.entity(entity);
        if existing_plan != Some(&plan) {
            entity_commands.insert(plan);
        }
        if plan.enabled {
            if !has_contact_shadows {
                entity_commands.insert(ContactShadows::default());
            }
        } else if has_contact_shadows {
            entity_commands.remove::<ContactShadows>();
        }
    }

    if !any_camera {
        return;
    }

    for mut light in &mut directional_lights {
        if light.contact_shadows_enabled != any_enabled {
            light.contact_shadows_enabled = any_enabled;
        }
    }
    for mut light in &mut point_lights {
        if light.contact_shadows_enabled != any_enabled {
            light.contact_shadows_enabled = any_enabled;
        }
    }
    for mut light in &mut spot_lights {
        if light.contact_shadows_enabled != any_enabled {
            light.contact_shadows_enabled = any_enabled;
        }
    }
}

/// Marks character meshes (`AnimeCharacterMaterial` or [`AnimeHairPart`]) as
/// [`NotShadowCaster`] so the character's own skull/hair/body cannot dirty the
/// face with self-shadowing.
///
/// External `StandardMaterial` scene occluders are untouched and keep casting
/// directional shadows onto the face.
#[allow(clippy::type_complexity)]
fn apply_face_self_shadow_mask_system(
    mut commands: Commands,
    materials: Option<Res<Assets<AnimeCharacterMaterial>>>,
    meshes: Query<
        (
            Entity,
            Option<&MeshMaterial3d<AnimeCharacterMaterial>>,
            Has<AnimeHairPart>,
            Has<NotShadowCaster>,
        ),
        With<Mesh3d>,
    >,
) {
    for (entity, material, is_hair_part, already_masked) in &meshes {
        if already_masked {
            continue;
        }
        let is_character_material = material
            .and_then(|material| {
                materials
                    .as_ref()
                    .and_then(|materials| materials.get(&material.0))
            })
            .is_some();
        if is_hair_part || is_character_material {
            commands.entity(entity).try_insert(NotShadowCaster);
        }
    }
}

/// Plugin integrating `ContactShadows` with the anime camera/quality presets
/// and shielding the face from character self-shadowing.
///
/// Safe under headless / `MinimalPlugins` apps: it only registers component
/// types and main-world `PostUpdate` systems.
#[derive(Default)]
pub struct AnimeContactShadowPlugin;

impl Plugin for AnimeContactShadowPlugin {
    fn build(&self, app: &mut App) {
        ensure_quality_resource(app);
        app.register_type::<ContactShadowPlan>().add_systems(
            PostUpdate,
            (
                apply_contact_shadow_plan_system,
                apply_face_self_shadow_mask_system,
            ),
        );
    }
}
