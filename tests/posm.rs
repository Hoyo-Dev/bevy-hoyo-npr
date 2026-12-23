//! `FACE-04` optional character close-up POSM shadow tests.
//!
//! CPU tests (never ignored) cover the orthographic fit/alignment math, the
//! distance fade and CSM combination helpers, the quality/preset gating matrix
//! and the zero-leak camera/texture lifecycle. The ignored GPU test renders a
//! close-up shadow scene offscreen and verifies that:
//! - POSM produces a sharper shadow edge than native CSM without a black seam
//!   or double darkening;
//! - disabling `enable_character_posm` is pixel-identical to native CSM;
//! - no wgpu validation errors occur and PNGs are written under
//!   `tests/output/`.

mod common;

use std::sync::{Arc, Mutex};

use bevy::{
    app::{PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, RenderAssetUsages},
    camera::{CameraPlugin, CameraProjection, RenderTarget},
    core_pipeline::{
        CorePipelinePlugin,
        prepass::{DepthPrepass, NormalPrepass},
        tonemapping::{DebandDither, Tonemapping},
    },
    diagnostic::FrameCountPlugin,
    gizmos::GizmoPlugin,
    gltf::GltfPlugin,
    image::ImagePlugin,
    light::{CascadeShadowConfig, LightPlugin},
    log::{
        tracing::{
            self, Event, Subscriber,
            field::{Field, Visit},
        },
        tracing_subscriber::{
            layer::{Context, Layer},
            prelude::*,
            registry::LookupSpan,
        },
    },
    mesh::{Indices, Mesh, Mesh3d, MeshPlugin, PrimitiveTopology},
    pbr::{MeshMaterial3d, PbrPlugin, StandardMaterial},
    prelude::*,
    render::{
        RenderPlugin,
        render_resource::{TextureFormat, TextureUsages},
        renderer::RenderAdapterInfo,
    },
    time::TimePlugin,
    transform::TransformPlugin,
};
use bevy_hoyo_npr::{
    AnimeCameraPreset, AnimeCharacterPlugin, AnimeQualityPreset, CharacterCloseupShadowPlugin,
    CharacterCloseupShadowTarget, CharacterPosmPlan, POSM_SHADOW_MAP_SIZE, PosmShadowCamera,
    character_posm_plan, character_world_bounds, combine_posm_with_csm,
    directional_light_travel_direction, fit_ortho_shadow_camera, posm_blend_weight,
    quality_supports_character_posm,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion,
    offscreen_output_path,
};

// ---------------------------------------------------------------------------
// CPU unit tests
// ---------------------------------------------------------------------------

#[test]
fn ortho_fit_covers_bounds_and_aligns_with_light_direction() {
    let bounds_min = Vec3::new(-0.55, -0.85, -0.35);
    let bounds_max = Vec3::new(0.65, 0.95, 0.45);
    let light_direction = Vec3::new(0.4, -0.7, 0.5).normalize();
    let fit = fit_ortho_shadow_camera(bounds_min, bounds_max, light_direction, 1024);

    assert_eq!(fit.width, fit.height, "shadow map must be square");
    assert!(fit.width > 0.0 && fit.width.is_finite());
    assert!(
        (fit.texel_size - fit.width / 1024.0).abs() < 1e-6,
        "texel size must match map resolution"
    );
    assert!(fit.near < fit.far && fit.far > 0.0);

    let forward = fit.transform.rotation * Vec3::NEG_Z;
    assert!(
        forward.dot(light_direction) > 0.9999,
        "camera forward must align with the light travel direction: {forward:?} vs {light_direction:?}"
    );
    let bounds_center = (bounds_min + bounds_max) * 0.5;
    assert!(
        (fit.transform.translation - bounds_center).dot(light_direction) < 0.0,
        "camera must sit on the light-facing side of the bounds"
    );

    let projection = fit.orthographic_projection();
    let clip_from_view = projection.get_clip_from_view();
    let view_from_world = Mat4::from(fit.transform.compute_affine()).inverse();
    let mut max_abs_x = 0.0f32;
    let mut max_abs_y = 0.0f32;
    for index in 0..8u32 {
        let corner = Vec3::new(
            if index & 1 == 0 {
                bounds_min.x
            } else {
                bounds_max.x
            },
            if index & 2 == 0 {
                bounds_min.y
            } else {
                bounds_max.y
            },
            if index & 4 == 0 {
                bounds_min.z
            } else {
                bounds_max.z
            },
        );
        let clip = clip_from_view * view_from_world * corner.extend(1.0);
        assert!(clip.w.abs() > 1e-6, "orthographic clip w must be non-zero");
        let ndc = clip / clip.w;
        assert!(
            ndc.x.abs() <= 1.0001 && ndc.y.abs() <= 1.0001,
            "corner {corner:?} must fit inside the ortho view: ndc={ndc:?}"
        );
        assert!(
            (-0.0001..=1.0001).contains(&ndc.z),
            "corner depth must stay inside [0, 1]: ndc.z={}",
            ndc.z
        );
        max_abs_x = max_abs_x.max(ndc.x.abs());
        max_abs_y = max_abs_y.max(ndc.y.abs());
    }
    assert!(
        max_abs_x.max(max_abs_y) > 0.9,
        "fitted projection should tightly cover the bounds, got max ndc {max_abs_x}/{max_abs_y}"
    );

    // Degenerate light directions fall back to straight down.
    let fallback = fit_ortho_shadow_camera(
        Vec3::new(-0.5, 0.0, -0.5),
        Vec3::new(0.5, 1.0, 0.5),
        Vec3::ZERO,
        512,
    );
    assert!(((fallback.transform.rotation * Vec3::NEG_Z) - Vec3::NEG_Y).length() < 1e-5);
}

#[test]
fn target_world_bounds_and_light_direction_helpers() {
    let target =
        CharacterCloseupShadowTarget::new(Vec3::new(0.0, 0.2, 0.0), Vec3::new(0.5, 0.4, 0.3));
    let global = GlobalTransform::from_translation(Vec3::new(1.0, 2.0, 3.0));
    let (min, max) = character_world_bounds(&global, &target);
    assert!(
        (min - Vec3::new(0.5, 1.8, 2.7)).length() < 1e-5,
        "min={min:?}"
    );
    assert!(
        (max - Vec3::new(1.5, 2.6, 3.3)).length() < 1e-5,
        "max={max:?}"
    );

    let light_global =
        GlobalTransform::from(Transform::from_xyz(0.0, 5.0, 0.0).looking_at(Vec3::ZERO, Vec3::Y));
    let direction = directional_light_travel_direction(&light_global);
    assert!(
        (direction - Vec3::NEG_Y).length() < 1e-4,
        "light at +Y looking at the origin shines downward, got {direction:?}"
    );
}

#[test]
fn blend_weight_and_combination_are_smooth_and_never_double_darken() {
    // Distance fade: 1 at/inside inner, 0 at/outside outer, smooth in between.
    assert_eq!(posm_blend_weight(0.0, 2.0, 4.0), 1.0);
    assert_eq!(posm_blend_weight(2.0, 2.0, 4.0), 1.0);
    assert_eq!(posm_blend_weight(4.0, 2.0, 4.0), 0.0);
    assert_eq!(posm_blend_weight(8.0, 2.0, 4.0), 0.0);
    let mid = posm_blend_weight(3.0, 2.0, 4.0);
    assert!((mid - 0.5).abs() < 1e-6, "midpoint must be 0.5, got {mid}");
    let near_inner = posm_blend_weight(2.02, 2.0, 4.0);
    let near_outer = posm_blend_weight(3.98, 2.0, 4.0);
    assert!(
        near_inner > 0.999,
        "smooth ease-in close to inner: {near_inner}"
    );
    assert!(
        near_outer < 0.001,
        "smooth ease-out close to outer: {near_outer}"
    );
    let mut previous = 1.0_f32;
    for step in 0..=100 {
        let distance = 1.5 + step as f32 * 0.03;
        let weight = posm_blend_weight(distance, 2.0, 4.0);
        assert!((0.0..=1.0).contains(&weight));
        assert!(
            weight <= previous + 1e-6,
            "fade must decrease with distance"
        );
        previous = weight;
    }
    assert_eq!(posm_blend_weight(f32::NAN, 2.0, 4.0), 0.0);
    assert_eq!(posm_blend_weight(f32::INFINITY, 2.0, 4.0), 0.0);
    assert_eq!(posm_blend_weight(3.0, 4.0, 4.0), 0.0);
    assert_eq!(posm_blend_weight(3.0, 4.0, 2.0), 0.0);

    // Both lit / both shadowed / mixed visibility.
    assert_eq!(combine_posm_with_csm(1.0, 1.0, 1.0), 1.0);
    assert_eq!(combine_posm_with_csm(0.0, 1.0, 1.0), 0.0);
    assert_eq!(combine_posm_with_csm(1.0, 0.0, 1.0), 0.0);
    assert_eq!(combine_posm_with_csm(0.0, 0.0, 1.0), 0.0);

    // No multiplicative double darkening: 0.5 * 0.5 would be 0.25.
    let combined = combine_posm_with_csm(0.5, 0.5, 1.0);
    assert!(
        (combined - 0.5).abs() < 1e-6,
        "overlapping shadows must clamp to minimum visibility, got {combined}"
    );
    assert!((combine_posm_with_csm(0.5, 0.5, 0.5) - 0.5).abs() < 1e-6);
    assert!((combine_posm_with_csm(0.3, 0.8, 1.0) - 0.3).abs() < 1e-6);
    assert!((combine_posm_with_csm(0.3, 0.8, 0.0) - 0.8).abs() < 1e-6);
    assert!((combine_posm_with_csm(0.3, 0.8, 0.5) - 0.55).abs() < 1e-6);

    // Continuity and monotonicity across the transition band.
    let mut previous = combine_posm_with_csm(0.2, 0.9, 0.0);
    for step in 1..=50 {
        let weight = step as f32 / 50.0;
        let value = combine_posm_with_csm(0.2, 0.9, weight);
        let floor = 0.2_f32.min(0.9);
        assert!(value >= floor - 1e-6 && value <= 0.9 + 1e-6);
        assert!(value <= previous + 1e-6);
        assert!((value - previous).abs() < 0.05, "no abrupt seam");
        previous = value;
    }
    assert_eq!(combine_posm_with_csm(f32::NAN, 0.5, 1.0), 0.5);
    assert_eq!(combine_posm_with_csm(0.5, f32::NAN, 1.0), 0.5);
    assert_eq!(combine_posm_with_csm(0.5, 0.5, f32::NAN), 0.5);
}

#[test]
fn quality_matrix_gates_posm_to_pc_high_only() {
    assert!(quality_supports_character_posm(AnimeQualityPreset::PcHigh));
    assert!(!quality_supports_character_posm(
        AnimeQualityPreset::MobileMedium
    ));
    assert!(!quality_supports_character_posm(AnimeQualityPreset::WebLow));

    assert!(character_posm_plan(AnimeQualityPreset::PcHigh, true).enabled);
    assert!(!character_posm_plan(AnimeQualityPreset::PcHigh, false).enabled);
    assert!(!character_posm_plan(AnimeQualityPreset::MobileMedium, true).enabled);
    assert!(!character_posm_plan(AnimeQualityPreset::MobileMedium, false).enabled);
    assert!(!character_posm_plan(AnimeQualityPreset::WebLow, true).enabled);
    assert!(!character_posm_plan(AnimeQualityPreset::WebLow, false).enabled);

    let mut app = App::new();
    app.insert_resource(AnimeQualityPreset::PcHigh);
    app.add_plugins((
        MinimalPlugins,
        TransformPlugin,
        CharacterCloseupShadowPlugin,
    ));

    let light = app
        .world_mut()
        .spawn((
            DirectionalLight {
                shadow_maps_enabled: true,
                ..default()
            },
            Transform::from_xyz(0.0, 5.0, 0.0).looking_at(Vec3::ZERO, Vec3::Y),
            GlobalTransform::default(),
        ))
        .id();
    let camera = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            Camera::default(),
            AnimeCameraPreset::default(),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    app.world_mut().spawn((
        Transform::default(),
        GlobalTransform::default(),
        CharacterCloseupShadowTarget::default(),
    ));

    app.update();
    let world = app.world();
    assert_eq!(
        world.get::<CharacterPosmPlan>(camera).copied(),
        Some(CharacterPosmPlan { enabled: true })
    );
    let registry = world.resource::<bevy_hoyo_npr::CharacterPosmRegistry>();
    assert_eq!(
        registry.len(),
        1,
        "PcHigh + enabled switch must create POSM"
    );
    assert_eq!(
        world
            .get::<CascadeShadowConfig>(light)
            .map(|c| c.bounds.len()),
        Some(1),
        "POSM focuses the main light into a single tight cascade"
    );

    // MobileMedium disables POSM completely and restores native cascades.
    app.insert_resource(AnimeQualityPreset::MobileMedium);
    app.update();
    let world = app.world();
    assert_eq!(
        world.get::<CharacterPosmPlan>(camera).copied(),
        Some(CharacterPosmPlan { enabled: false })
    );
    assert!(
        world
            .resource::<bevy_hoyo_npr::CharacterPosmRegistry>()
            .is_empty()
    );
    assert_eq!(
        world
            .get::<CascadeShadowConfig>(light)
            .map(|c| c.bounds.len()),
        Some(4),
        "disabling POSM restores the default 4-cascade CSM config"
    );
    assert!(
        world.get::<PosmShadowCamera>(camera).is_none(),
        "the main camera is never a POSM shadow camera"
    );

    // WebLow stays disabled even if the camera switch is on.
    app.insert_resource(AnimeQualityPreset::WebLow);
    app.update();
    assert!(
        app.world()
            .resource::<bevy_hoyo_npr::CharacterPosmRegistry>()
            .is_empty()
    );

    // PcHigh again enables POSM.
    app.insert_resource(AnimeQualityPreset::PcHigh);
    app.update();
    assert_eq!(
        app.world()
            .resource::<bevy_hoyo_npr::CharacterPosmRegistry>()
            .len(),
        1
    );

    // Camera preset switch off disables POSM on PcHigh.
    app.world_mut()
        .entity_mut(camera)
        .insert(AnimeCameraPreset {
            enable_character_posm: false,
            ..Default::default()
        });
    app.update();
    let world = app.world();
    assert_eq!(
        world.get::<CharacterPosmPlan>(camera).copied(),
        Some(CharacterPosmPlan { enabled: false })
    );
    assert!(
        world
            .resource::<bevy_hoyo_npr::CharacterPosmRegistry>()
            .is_empty()
    );
    assert_eq!(
        world
            .get::<CascadeShadowConfig>(light)
            .map(|c| c.bounds.len()),
        Some(4)
    );

    // Re-enabling recreates the POSM resources.
    app.world_mut()
        .entity_mut(camera)
        .insert(AnimeCameraPreset::default());
    app.update();
    assert_eq!(
        app.world()
            .resource::<bevy_hoyo_npr::CharacterPosmRegistry>()
            .len(),
        1
    );
}

#[test]
fn posm_lifecycle_releases_camera_and_texture_on_despawn() {
    let mut app = App::new();
    app.insert_resource(AnimeQualityPreset::PcHigh);
    app.add_plugins((
        MinimalPlugins,
        TransformPlugin,
        CharacterCloseupShadowPlugin,
    ));

    let light = app
        .world_mut()
        .spawn((
            DirectionalLight {
                shadow_maps_enabled: true,
                ..default()
            },
            Transform::from_xyz(0.0, 5.0, 0.0).looking_at(Vec3::ZERO, Vec3::Y),
            GlobalTransform::default(),
        ))
        .id();
    app.world_mut().spawn((
        Camera3d::default(),
        Camera::default(),
        AnimeCameraPreset::default(),
        Transform::default(),
        GlobalTransform::default(),
    ));
    let character = app
        .world_mut()
        .spawn((
            Transform::from_xyz(0.0, 0.0, 0.0),
            GlobalTransform::default(),
            CharacterCloseupShadowTarget::default(),
        ))
        .id();

    app.update();
    let (camera_entity, image_handle) = {
        let world = app.world();
        let registry = world.resource::<bevy_hoyo_npr::CharacterPosmRegistry>();
        assert_eq!(registry.len(), 1);
        assert!(!registry.is_empty());
        let entry = registry
            .get(character)
            .expect("character must be tracked")
            .clone();
        assert_eq!(entry.character, character);
        assert!(world.get_entity(entry.camera_entity).is_ok());
        assert!(world.get::<Camera3d>(entry.camera_entity).is_some());
        assert!(
            world.get::<PosmShadowCamera>(entry.camera_entity).is_some(),
            "associated entity must be tagged as a POSM camera"
        );
        assert!(
            matches!(
                world.get::<Projection>(entry.camera_entity),
                Some(Projection::Orthographic(_))
            ),
            "POSM camera must use an orthographic projection"
        );
        let image = world
            .resource::<Assets<Image>>()
            .get(&entry.depth_texture)
            .expect("1024x1024 POSM depth image must exist");
        assert_eq!(
            (
                image.texture_descriptor.size.width,
                image.texture_descriptor.size.height
            ),
            (POSM_SHADOW_MAP_SIZE, POSM_SHADOW_MAP_SIZE)
        );
        assert_eq!((POSM_SHADOW_MAP_SIZE, POSM_SHADOW_MAP_SIZE), (1024, 1024));
        let camera_global = world
            .get::<GlobalTransform>(entry.camera_entity)
            .expect("POSM camera transform");
        let light_travel = directional_light_travel_direction(
            world
                .get::<GlobalTransform>(light)
                .expect("light transform"),
        );
        assert!(
            (camera_global.rotation() * Vec3::NEG_Z).dot(light_travel) > 0.999,
            "POSM camera must look along the main directional light"
        );
        (entry.camera_entity, entry.depth_texture.clone())
    };

    // Despawning the character must clean up camera entity, texture and table.
    app.world_mut().entity_mut(character).despawn();
    app.update();
    let world = app.world();
    let registry = world.resource::<bevy_hoyo_npr::CharacterPosmRegistry>();
    assert!(registry.is_empty(), "tracking table must be empty");
    assert_eq!(registry.len(), 0);
    assert!(registry.get(character).is_none());
    assert!(
        world.get_entity(camera_entity).is_err(),
        "associated POSM camera entity must be despawned"
    );
    assert!(
        world
            .resource::<Assets<Image>>()
            .get(&image_handle)
            .is_none(),
        "1024x1024 POSM image handle must be removed from Assets<Image>"
    );
    assert_eq!(
        world
            .get::<CascadeShadowConfig>(light)
            .map(|c| c.bounds.len()),
        Some(4),
        "light cascade config must be restored after despawn"
    );
}

// ---------------------------------------------------------------------------
// GPU offscreen test
// ---------------------------------------------------------------------------

fn new_posm_offscreen(
    config: OffscreenConfig,
    quality: AnimeQualityPreset,
    enable_character_posm: bool,
) -> OffscreenApp {
    let mut app = App::new();
    app.insert_resource(ClearColor(config.clear_color));
    app.add_message::<bevy::window::WindowResized>()
        .add_message::<bevy::window::WindowCreated>()
        .add_message::<bevy::window::WindowScaleFactorChanged>()
        .add_message::<bevy::window::WindowClosing>();
    app.add_plugins((
        TaskPoolPlugin::default(),
        FrameCountPlugin,
        TimePlugin,
        TransformPlugin,
        AssetPlugin::default(),
        RenderPlugin {
            synchronous_pipeline_compilation: true,
            ..default()
        },
        ImagePlugin::default(),
        MeshPlugin,
        CameraPlugin,
        LightPlugin,
        GizmoPlugin,
        CorePipelinePlugin,
        GltfPlugin::default(),
        PbrPlugin::default(),
    ));
    // `AnimeCharacterPlugin` now composes `AnimeFacePlugin`, which mounts
    // `CharacterCloseupShadowPlugin` exactly once by default; the native CSM
    // reference scene disables POSM through `enable_character_posm = false`.
    app.add_plugins(AnimeCharacterPlugin);
    app.add_plugins(ScheduleRunnerPlugin::run_once());

    while app.plugins_state() == PluginsState::Adding {
        bevy::tasks::tick_global_task_pools_on_main_thread();
    }
    app.finish();
    app.cleanup();

    let info = app.world().resource::<RenderAdapterInfo>();
    let adapter = AdapterSnapshot {
        backend: info.backend.to_string(),
        adapter: info.name.clone(),
        device_type: format!("{:?}", info.device_type),
        driver: info.driver.clone(),
        driver_info: info.driver_info.clone(),
    };

    let mut image = Image::new_target_texture(
        config.width,
        config.height,
        TextureFormat::Rgba8UnormSrgb,
        None,
    );
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let target = app.world_mut().resource_mut::<Assets<Image>>().add(image);

    let camera_preset = AnimeCameraPreset {
        enable_depth_edge_light: false,
        enable_hair_shadow: false,
        enable_eyebrow_overlay: false,
        enable_outline: false,
        enable_contact_shadows: false,
        enable_character_posm,
        enable_logc_lut: false,
        ..Default::default()
    };
    app.world_mut().spawn((
        Camera3d::default(),
        Camera {
            clear_color: ClearColorConfig::Custom(config.clear_color),
            ..default()
        },
        RenderTarget::Image(target.clone().into()),
        Msaa::Off,
        Tonemapping::Linear,
        DebandDither::Disabled,
        DepthPrepass,
        NormalPrepass,
        camera_preset,
        quality,
        Transform::from_xyz(0.0, 0.0, config.camera_distance).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    OffscreenApp {
        app,
        target,
        config,
        adapter,
    }
}

fn quad_mesh(half_width: f32, half_height: f32) -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![
            [-half_width, -half_height, 0.0],
            [half_width, -half_height, 0.0],
            [half_width, half_height, 0.0],
            [-half_width, half_height, 0.0],
        ],
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 4]);
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_UV_0,
        vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
    );
    mesh.insert_indices(Indices::U32(vec![0, 1, 2, 0, 2, 3]));
    mesh
}

fn standard_material(world: &mut World, color: Color) -> Handle<StandardMaterial> {
    world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial {
            base_color: color,
            perceptual_roughness: 1.0,
            metallic: 0.0,
            ..default()
        })
}

fn luminance(pixel: [u8; 4]) -> f32 {
    0.2126 * f32::from(pixel[0]) + 0.7152 * f32::from(pixel[1]) + 0.0722 * f32::from(pixel[2])
}

fn region_luminances(image: &CapturedImage, region: PixelRegion) -> Vec<f32> {
    let mut values = Vec::with_capacity((region.width * region.height) as usize);
    for y in region.y..region.y + region.height {
        for x in region.x..region.x + region.width {
            values.push(luminance(image.pixel(x, y).expect("pixel in bounds")));
        }
    }
    values
}

struct EdgeMetrics {
    min_luminance: f32,
    max_luminance: f32,
    sharpest_gradient: f32,
    transition_pixels: u32,
}

fn shadow_edge_metrics(image: &CapturedImage, region: PixelRegion) -> EdgeMetrics {
    let values = region_luminances(image, region);
    assert!(!values.is_empty());
    let mut sorted = values.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let low = sorted[sorted.len() / 10];
    let high = sorted[sorted.len() * 9 / 10];
    let contrast = (high - low).max(0.0);
    let transition_low = low + 0.15 * contrast;
    let transition_high = high - 0.15 * contrast;
    let transition_pixels = values
        .iter()
        .filter(|&&v| v > transition_low && v < transition_high)
        .count() as u32;

    let mut sharpest_gradient = 0.0f32;
    for y in region.y..region.y + region.height {
        for x in region.x..region.x + region.width {
            let current = luminance(image.pixel(x, y).expect("pixel in bounds"));
            if x + 1 < region.x + region.width {
                let right = luminance(image.pixel(x + 1, y).expect("pixel in bounds"));
                sharpest_gradient = sharpest_gradient.max((right - current).abs());
            }
            if y + 1 < region.y + region.height {
                let below = luminance(image.pixel(x, y + 1).expect("pixel in bounds"));
                sharpest_gradient = sharpest_gradient.max((below - current).abs());
            }
        }
    }

    EdgeMetrics {
        min_luminance: sorted[0],
        max_luminance: sorted[sorted.len() - 1],
        sharpest_gradient,
        transition_pixels,
    }
}

fn max_channel_delta(a: &CapturedImage, b: &CapturedImage) -> f32 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let mut max_delta = 0.0f32;
    for y in 0..a.height {
        for x in 0..a.width {
            let pa = a.pixel(x, y).expect("pixel in bounds");
            let pb = b.pixel(x, y).expect("pixel in bounds");
            for channel in 0..3 {
                let delta = (f32::from(pa[channel]) - f32::from(pb[channel])).abs();
                max_delta = max_delta.max(delta);
            }
        }
    }
    max_delta
}

fn capture_save(offscreen: &mut OffscreenApp, file_name: &str) -> CapturedImage {
    let image = offscreen
        .capture()
        .unwrap_or_else(|err| panic!("POSM capture failed: {err}"));
    let output = offscreen_output_path(file_name);
    image
        .save_png(&output)
        .unwrap_or_else(|err| panic!("failed to save {}: {err}", output.display()));
    image
}

#[derive(Clone, Default)]
struct ErrorLogCapture(Arc<Mutex<Vec<String>>>);

struct MessageVisitor(String);

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0.push_str(&format!("{value:?}"));
        } else {
            self.0.push_str(&format!(" {}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0.push_str(value);
        } else {
            self.0.push_str(&format!(" {}={value}", field.name()));
        }
    }
}

impl<S> Layer<S> for ErrorLogCapture
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        if *event.metadata().level() != tracing::Level::ERROR {
            return;
        }
        let mut visitor = MessageVisitor(String::new());
        event.record(&mut visitor);
        if let Ok(mut events) = self.0.lock() {
            events.push(format!(
                "[{} {}] {}",
                event.metadata().target(),
                event.metadata().name(),
                visitor.0
            ));
        }
    }
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_posm_sharpens_closeup_shadow_without_double_darkening() {
    bevy_hoyo_npr::set_global_render_features(bevy_hoyo_npr::AnimeRenderFeatures {
        depth_edge_light: false,
        hair_shadow: false,
    });
    let capture = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(capture.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let config = OffscreenConfig {
        width: 256,
        height: 256,
        clear_color: Color::srgb_u8(16, 32, 72),
        camera_distance: 3.0,
        ..OffscreenConfig::default()
    };

    let render_scene = |enable_character_posm: bool, file_name: &str| {
        let mut offscreen = new_posm_offscreen(
            config.clone(),
            AnimeQualityPreset::PcHigh,
            enable_character_posm,
        );
        let receiver_mesh = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(1.1, 1.1));
        let caster_mesh = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.28, 0.28));
        let (receiver_material, caster_material) = {
            let world = offscreen.app.world_mut();
            (
                standard_material(world, Color::srgb(0.78, 0.78, 0.78)),
                standard_material(world, Color::srgb(0.1, 0.1, 0.1)),
            )
        };
        let light_dir = Vec3::new(0.35, 0.5, 0.8).normalize();
        {
            let world = offscreen.app.world_mut();
            world.spawn((
                Mesh3d(receiver_mesh),
                MeshMaterial3d(receiver_material),
                CharacterCloseupShadowTarget::new(Vec3::ZERO, Vec3::new(0.9, 0.9, 0.4)),
                Name::new("POSM_Receiver"),
            ));
            world.spawn((
                Mesh3d(caster_mesh),
                MeshMaterial3d(caster_material),
                Transform::from_xyz(0.25, 0.35, 0.55),
                Name::new("POSM_Caster"),
            ));
            world.spawn((
                DirectionalLight {
                    illuminance: 10_000.0,
                    shadow_maps_enabled: true,
                    ..default()
                },
                Transform::from_translation(light_dir * 6.0).looking_at(Vec3::ZERO, Vec3::Y),
            ));
        }
        capture_save(&mut offscreen, file_name)
    };

    let native_csm = render_scene(false, "face04_posm_native_csm.png");
    let posm_on = render_scene(true, "face04_posm_on.png");
    let posm_disabled = render_scene(false, "face04_posm_off.png");

    let disabled_delta = max_channel_delta(&native_csm, &posm_disabled);
    println!("[face04] disabled_vs_native_max_delta={disabled_delta:.3}");
    assert!(
        disabled_delta <= 1.0,
        "disabling enable_character_posm must match native CSM, got max delta {disabled_delta:.3}"
    );

    // Interior receiver region covering the cast shadow but not the wall rim.
    let region = PixelRegion::new(78, 126, 104, 84);
    let native_metrics = shadow_edge_metrics(&native_csm, region);
    let posm_metrics = shadow_edge_metrics(&posm_on, region);
    println!(
        "[face04] native min={:.2} max={:.2} grad={:.2} transition={}",
        native_metrics.min_luminance,
        native_metrics.max_luminance,
        native_metrics.sharpest_gradient,
        native_metrics.transition_pixels
    );
    println!(
        "[face04] posm   min={:.2} max={:.2} grad={:.2} transition={}",
        posm_metrics.min_luminance,
        posm_metrics.max_luminance,
        posm_metrics.sharpest_gradient,
        posm_metrics.transition_pixels
    );

    let contrast = native_metrics.max_luminance - native_metrics.min_luminance;
    assert!(
        contrast > 10.0,
        "scene must contain a visible cast shadow, got contrast {contrast:.2}"
    );
    let sharper = posm_metrics.sharpest_gradient > native_metrics.sharpest_gradient + 0.25;
    let narrower = posm_metrics.transition_pixels < native_metrics.transition_pixels
        && posm_metrics.sharpest_gradient + 0.05 >= native_metrics.sharpest_gradient;
    assert!(
        sharper || narrower,
        "POSM shadow edge must be sharper than native CSM (native grad {:.2}/transition {}, posm grad {:.2}/transition {})",
        native_metrics.sharpest_gradient,
        native_metrics.transition_pixels,
        posm_metrics.sharpest_gradient,
        posm_metrics.transition_pixels
    );

    assert!(
        posm_metrics.min_luminance > 8.0,
        "POSM must not produce a black seam; min luminance {:.2}",
        posm_metrics.min_luminance
    );
    assert!(
        posm_metrics.min_luminance >= native_metrics.min_luminance - 2.0,
        "POSM must not double-darken shadows (native min {:.2}, posm min {:.2})",
        native_metrics.min_luminance,
        posm_metrics.min_luminance
    );

    let reloaded = common::offscreen::load_png(offscreen_output_path("face04_posm_on.png"))
        .expect("POSM PNG should reload");
    assert_eq!((reloaded.width, reloaded.height), (256, 256));

    bevy_hoyo_npr::set_global_render_features(bevy_hoyo_npr::AnimeRenderFeatures::default());

    let errors = capture.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[face04] captured ERROR log: {error}");
    }
    let fatal_errors: Vec<&String> = errors
        .iter()
        .filter(|error| {
            let lower = error.to_ascii_lowercase();
            lower.contains("validation")
                || lower.contains("wgpu")
                || lower.contains("uncaptured")
                || lower.contains("error encountered while rendering")
        })
        .collect();
    assert!(
        fatal_errors.is_empty(),
        "wgpu validation/rendering errors were logged: {fatal_errors:?}"
    );
}
