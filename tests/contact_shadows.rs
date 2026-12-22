//! `FACE-03` ContactShadows integration and facial self-shadow masking tests.
//!
//! CPU tests (never ignored) cover the camera/quality/light switch matrix,
//! the `NotShadowCaster` self-shadow mask system and the double-darkening
//! floor reference formulas. The ignored GPU test mounts
//! [`AnimeContactShadowPlugin`] offscreen and verifies:
//! - near geometry (collar) produces a visible contact-shadow difference when
//!   `ContactShadows` is enabled vs disabled, and `WebLow` is pixel-identical
//!   to the disabled baseline;
//! - character skull/hair meshes do not dirty the face when directional
//!   shadows are enabled (control StandardMaterial occluder still does);
//! - an external scene occluder casts a shadow onto the face while a region
//!   already in FaceSDF shadow is not double-darkened to black;
//! - no wgpu validation errors, with PNGs written under `tests/output/`.

mod common;

use std::sync::{Arc, Mutex};

use bevy::{
    app::{PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, RenderAssetUsages},
    camera::{CameraPlugin, RenderTarget},
    core_pipeline::{
        CorePipelinePlugin,
        prepass::{DepthPrepass, NormalPrepass},
        tonemapping::{DebandDither, Tonemapping},
    },
    diagnostic::FrameCountPlugin,
    gizmos::GizmoPlugin,
    gltf::GltfPlugin,
    image::ImagePlugin,
    light::{LightPlugin, NotShadowCaster},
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
    pbr::{ContactShadows, MeshMaterial3d, PbrPlugin, StandardMaterial},
    prelude::*,
    render::{
        RenderPlugin,
        render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages},
        renderer::RenderAdapterInfo,
    },
    time::TimePlugin,
    transform::TransformPlugin,
};
use bevy_hoyo_npr::{
    AnimeCameraPreset, AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeContactShadowPlugin,
    AnimeHairPart, AnimeMaterialConfig, AnimeMaterialKind, AnimePreset, AnimeQualityPreset,
    CONTACT_SHADOW_MIN_MULTIPLIER, ContactShadowPlan, FACE_SHADOW_MIN_MULTIPLIER,
    contact_shadow_multiplier, contact_shadow_plan, face_scene_shadow_multiplier,
    quality_supports_contact_shadows,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion,
    offscreen_output_path,
};

const BACKGROUND_RGB: [u8; 3] = [16, 32, 72];

// ---------------------------------------------------------------------------
// CPU unit tests
// ---------------------------------------------------------------------------

#[test]
fn contact_shadow_switch_matrix_adds_and_removes_camera_and_light_components() {
    let mut app = App::new();
    app.insert_resource(AnimeQualityPreset::PcHigh);
    app.add_plugins((MinimalPlugins, AnimeContactShadowPlugin));

    let camera = app
        .world_mut()
        .spawn((Camera3d::default(), AnimeCameraPreset::default()))
        .id();
    let directional = app.world_mut().spawn(DirectionalLight::default()).id();
    let point = app.world_mut().spawn(PointLight::default()).id();
    let spot = app.world_mut().spawn(SpotLight::default()).id();
    app.update();

    let world = app.world();
    assert!(
        world.get::<ContactShadows>(camera).is_some(),
        "PcHigh + enable_contact_shadows must mount ContactShadows"
    );
    assert_eq!(
        world.get::<ContactShadowPlan>(camera).copied(),
        Some(ContactShadowPlan { enabled: true })
    );
    assert!(
        world
            .get::<DirectionalLight>(directional)
            .unwrap()
            .contact_shadows_enabled
    );
    assert!(
        world
            .get::<PointLight>(point)
            .unwrap()
            .contact_shadows_enabled
    );
    assert!(
        world
            .get::<SpotLight>(spot)
            .unwrap()
            .contact_shadows_enabled
    );

    // Turning the camera preset switch off removes the component and disables
    // every light's contact shadows.
    app.world_mut()
        .entity_mut(camera)
        .insert(AnimeCameraPreset {
            enable_contact_shadows: false,
            ..Default::default()
        });
    app.update();
    let world = app.world();
    assert!(world.get::<ContactShadows>(camera).is_none());
    assert_eq!(
        world.get::<ContactShadowPlan>(camera).copied(),
        Some(ContactShadowPlan { enabled: false })
    );
    assert!(
        !world
            .get::<DirectionalLight>(directional)
            .unwrap()
            .contact_shadows_enabled
    );
    assert!(
        !world
            .get::<PointLight>(point)
            .unwrap()
            .contact_shadows_enabled
    );
    assert!(
        !world
            .get::<SpotLight>(spot)
            .unwrap()
            .contact_shadows_enabled
    );

    // Re-enabling restores both camera and light state.
    app.world_mut()
        .entity_mut(camera)
        .insert(AnimeCameraPreset::default());
    app.update();
    let world = app.world();
    assert!(world.get::<ContactShadows>(camera).is_some());
    assert!(
        world
            .get::<DirectionalLight>(directional)
            .unwrap()
            .contact_shadows_enabled
    );

    // WebLow disables contact shadows even when the camera switch is on.
    app.insert_resource(AnimeQualityPreset::WebLow);
    app.update();
    let world = app.world();
    assert!(world.get::<ContactShadows>(camera).is_none());
    assert_eq!(
        world.get::<ContactShadowPlan>(camera).copied(),
        Some(ContactShadowPlan { enabled: false })
    );
    assert!(
        !world
            .get::<DirectionalLight>(directional)
            .unwrap()
            .contact_shadows_enabled
    );

    // A per-camera quality component overrides the global WebLow resource.
    let high_camera = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            AnimeCameraPreset::default(),
            AnimeQualityPreset::PcHigh,
        ))
        .id();
    app.update();
    let world = app.world();
    assert!(world.get::<ContactShadows>(high_camera).is_some());
    assert!(
        world
            .get::<DirectionalLight>(directional)
            .unwrap()
            .contact_shadows_enabled,
        "any camera with an enabled plan turns light contact shadows on"
    );

    // MobileMedium is also allowed by the quality matrix.
    assert!(quality_supports_contact_shadows(
        AnimeQualityPreset::MobileMedium
    ));
    assert!(quality_supports_contact_shadows(AnimeQualityPreset::PcHigh));
    assert!(!quality_supports_contact_shadows(
        AnimeQualityPreset::WebLow
    ));
    assert!(!contact_shadow_plan(AnimeQualityPreset::WebLow, true).enabled);
    assert!(!contact_shadow_plan(AnimeQualityPreset::PcHigh, false).enabled);
    assert!(contact_shadow_plan(AnimeQualityPreset::MobileMedium, true).enabled);
}

#[test]
fn face_self_shadow_mask_marks_character_meshes_not_shadow_casters() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AnimeContactShadowPlugin));
    app.init_resource::<Assets<AnimeCharacterMaterial>>();
    let material = AnimeCharacterMaterial::new(
        AnimePreset::GenshinClassic,
        AnimeMaterialConfig::default(),
        Handle::default(),
        None,
        None,
        None,
        Handle::default(),
        None,
    );
    let material_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimeCharacterMaterial>>()
        .add(material);
    let face_mesh = app
        .world_mut()
        .spawn((
            Mesh3d(Handle::default()),
            MeshMaterial3d(material_handle),
            Name::new("FaceMesh"),
        ))
        .id();
    let hair_mesh = app
        .world_mut()
        .spawn((
            Mesh3d(Handle::default()),
            AnimeHairPart,
            Name::new("HairMesh"),
        ))
        .id();
    let external_mesh = app
        .world_mut()
        .spawn((Mesh3d(Handle::default()), Name::new("BuildingMesh")))
        .id();

    app.update();
    let world = app.world();
    assert!(
        world.get::<NotShadowCaster>(face_mesh).is_some(),
        "character-material meshes must be masked from shadow casting"
    );
    assert!(
        world.get::<NotShadowCaster>(hair_mesh).is_some(),
        "AnimeHairPart meshes must be masked from shadow casting"
    );
    assert!(
        world.get::<NotShadowCaster>(external_mesh).is_none(),
        "external scene meshes must keep casting shadows"
    );
}

#[test]
fn face_scene_shadow_multiplier_has_floor_and_prevents_double_darkening() {
    // No scene shadow => no change.
    assert_eq!(face_scene_shadow_multiplier(0.0, 0.0, 0.0), 1.0);
    assert_eq!(face_scene_shadow_multiplier(1.0, 0.5, 0.0), 1.0);

    // Scene shadow alone reaches the frozen floor and never goes below it.
    let scene_only = face_scene_shadow_multiplier(0.0, 0.0, 1.0);
    assert!(
        (scene_only - FACE_SHADOW_MIN_MULTIPLIER).abs() < 1e-6,
        "full scene shadow must hit the minimum multiplier, got {scene_only}"
    );
    let half_scene = face_scene_shadow_multiplier(0.0, 0.0, 0.5);
    assert!(half_scene > scene_only && half_scene < 1.0);

    // A face already fully in FaceSDF shadow is not darkened again.
    let face_shadowed = face_scene_shadow_multiplier(1.0, 0.0, 1.0);
    assert!(
        (face_shadowed - 1.0).abs() < 1e-6,
        "full FaceSDF shadow must neutralize extra scene darkening, got {face_shadowed}"
    );

    // Existing bang shadow also reduces the extra darkening.
    let hair_shadowed = face_scene_shadow_multiplier(0.0, 0.65, 1.0);
    assert!(
        hair_shadowed > scene_only && hair_shadowed < 1.0,
        "hair shadow should absorb part of the scene shadow: {hair_shadowed}"
    );

    // Exhaustive check: result is monotonic and never below the floor.
    for face_step in 0..=10 {
        let face = face_step as f32 / 10.0;
        for hair_step in 0..=5 {
            let hair = hair_step as f32 / 5.0;
            let mut previous = 1.0_f32;
            for scene_step in 0..=10 {
                let scene = scene_step as f32 / 10.0;
                let result = face_scene_shadow_multiplier(face, hair, scene);
                assert!(
                    result >= FACE_SHADOW_MIN_MULTIPLIER - 1e-6,
                    "result {result} fell below floor for face={face} hair={hair} scene={scene}"
                );
                assert!(
                    result <= 1.0 + 1e-6,
                    "result {result} exceeded 1.0 for face={face} hair={hair} scene={scene}"
                );
                assert!(
                    result <= previous + 1e-6,
                    "result must decrease as scene shadow grows"
                );
                previous = result;
            }
        }
    }

    // Non-finite inputs stay safe.
    assert_eq!(
        face_scene_shadow_multiplier(f32::NAN, f32::NAN, f32::NAN),
        1.0
    );
    assert!(face_scene_shadow_multiplier(0.0, 0.0, f32::INFINITY) >= FACE_SHADOW_MIN_MULTIPLIER);
}

#[test]
fn contact_shadow_multiplier_stays_above_minimum() {
    assert_eq!(contact_shadow_multiplier(1.0), 1.0);
    assert!(
        (contact_shadow_multiplier(0.0) - CONTACT_SHADOW_MIN_MULTIPLIER).abs() < 1e-6,
        "full contact shadow must clamp to the minimum multiplier"
    );
    let half = contact_shadow_multiplier(0.5);
    assert!(half > CONTACT_SHADOW_MIN_MULTIPLIER && half < 1.0);
    assert_eq!(contact_shadow_multiplier(f32::NAN), 1.0);
    assert_eq!(contact_shadow_multiplier(f32::NEG_INFINITY), 1.0);

    let shader = include_str!("../src/shaders/anime_material.wesl");
    assert!(shader.contains("anime_directional_shadow_visibility"));
    assert!(shader.contains("anime_contact_shadow_visibility"));
    assert!(shader.contains("FACE_SHADOW_MAX_DARKENING"));
    assert!(shader.contains("CONTACT_SHADOW_MIN_MULTIPLIER"));
}

// ---------------------------------------------------------------------------
// GPU offscreen test
// ---------------------------------------------------------------------------

fn new_contact_offscreen(
    config: OffscreenConfig,
    quality: AnimeQualityPreset,
    enable_contact_shadows: bool,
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
    // `AnimeContactShadowPlugin` exactly once by default.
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
        enable_contact_shadows,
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

fn solid_image(pixel: [u8; 4], format: TextureFormat) -> Image {
    Image::new(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixel.to_vec(),
        format,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    )
}

/// 64x64 SDF image with the left half R = `left_r` and right half R = `right_r`.
fn split_sdf_image(left_r: u8, right_r: u8) -> Image {
    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 64;
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for _ in 0..HEIGHT {
        for x in 0..WIDTH {
            let r = if x < WIDTH / 2 { left_r } else { right_r };
            pixels.extend_from_slice(&[r, 0, 0, 255]);
        }
    }
    Image::new(
        Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    )
}

/// 64x10 ramp LUT: left half dark shadow row, right half bright lit row.
fn two_tone_ramp_image() -> Image {
    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 10;
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for _ in 0..HEIGHT {
        for x in 0..WIDTH {
            let pixel = if x < WIDTH / 2 {
                [70, 70, 85, 255]
            } else {
                [255, 255, 255, 255]
            };
            pixels.extend_from_slice(&pixel);
        }
    }
    Image::new(
        Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    )
}

fn make_anime_material(
    world: &mut World,
    base_rgb: [u8; 4],
    kind: AnimeMaterialKind,
    sdf: Option<Image>,
    ramp: Option<Image>,
) -> Handle<AnimeCharacterMaterial> {
    let mut images = world.resource_mut::<Assets<Image>>();
    let base_color = images.add(solid_image(base_rgb, TextureFormat::Rgba8UnormSrgb));
    let ramp_lut = images
        .add(ramp.unwrap_or_else(|| solid_image([255, 255, 255, 255], TextureFormat::Rgba8Unorm)));
    // ILM.B = 0 disables the hard specular lobe; ILM.A = 0 selects zone 0.
    let packed_map_a = images.add(solid_image([255, 255, 0, 0], TextureFormat::Rgba8Unorm));
    let packed_map_b = images.add(match sdf {
        Some(image) => image,
        None => solid_image([128, 128, 128, 255], TextureFormat::Rgba8Unorm),
    });
    let config = AnimeMaterialConfig {
        material_kind: kind,
        ..Default::default()
    };
    let material = AnimeCharacterMaterial::new(
        AnimePreset::GenshinClassic,
        config,
        base_color,
        None,
        Some(packed_map_a),
        Some(packed_map_b),
        ramp_lut,
        None,
    );
    world
        .resource_mut::<Assets<AnimeCharacterMaterial>>()
        .add(material)
}

fn standard_material(world: &mut World, color: Color) -> Handle<StandardMaterial> {
    world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial {
            base_color: color,
            perceptual_roughness: 1.0,
            ..default()
        })
}

fn spawn_light(offscreen: &mut OffscreenApp, light_dir: Vec3, shadows: bool) {
    let light_dir = light_dir.normalize();
    offscreen.app.world_mut().spawn((
        DirectionalLight {
            illuminance: 10_000.0,
            shadow_maps_enabled: shadows,
            ..default()
        },
        Transform::from_translation(light_dir * 10.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}

fn luminance(pixel: [u8; 4]) -> f32 {
    0.2126 * f32::from(pixel[0]) + 0.7152 * f32::from(pixel[1]) + 0.0722 * f32::from(pixel[2])
}

fn region_luminance(image: &CapturedImage, region: PixelRegion) -> f32 {
    let [r, g, b] = image
        .region_mean_rgb(region)
        .expect("region in image bounds");
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn max_channel_delta_in_region(a: &CapturedImage, b: &CapturedImage, region: PixelRegion) -> f32 {
    let mut max_delta = 0.0f32;
    for y in region.y..region.y + region.height {
        for x in region.x..region.x + region.width {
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

fn darkened_pixel_count(baseline: &CapturedImage, enabled: &CapturedImage, threshold: f32) -> u32 {
    let mut count = 0u32;
    for y in 0..baseline.height {
        for x in 0..baseline.width {
            let pb = baseline.pixel(x, y).expect("pixel in bounds");
            let pe = enabled.pixel(x, y).expect("pixel in bounds");
            if luminance(pb) - luminance(pe) > threshold {
                count += 1;
            }
        }
    }
    count
}

fn capture_save(offscreen: &mut OffscreenApp, file_name: &str) -> CapturedImage {
    let image = offscreen
        .capture()
        .unwrap_or_else(|err| panic!("contact shadow capture failed: {err}"));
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
fn offscreen_contact_shadows_self_mask_and_external_shadow() {
    // Isolate FACE-03 from the process-global edge-light / hair-shadow switches
    // so quality-tier prepass differences cannot leak into the baselines.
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
        clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
        camera_distance: 3.0,
        ..OffscreenConfig::default()
    };

    // -----------------------------------------------------------------------
    // 1. Near collar geometry produces a visible contact-shadow difference.
    // -----------------------------------------------------------------------
    let render_collar_scene = |quality: AnimeQualityPreset,
                               enable_contact_shadows: bool,
                               file_name: &str| {
        let mut offscreen = new_contact_offscreen(config.clone(), quality, enable_contact_shadows);
        let wall_mesh = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(1.2, 1.2));
        let collar_mesh = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.7, 0.10));
        let (wall_material, collar_material) = {
            let world = offscreen.app.world_mut();
            (
                make_anime_material(
                    world,
                    [190, 170, 150, 255],
                    AnimeMaterialKind::Body,
                    None,
                    None,
                ),
                make_anime_material(
                    world,
                    [70, 60, 80, 255],
                    AnimeMaterialKind::Body,
                    None,
                    None,
                ),
            )
        };
        {
            let world = offscreen.app.world_mut();
            world.spawn((
                Mesh3d(wall_mesh),
                MeshMaterial3d(wall_material),
                Name::new("TorsoWall"),
            ));
            world.spawn((
                Mesh3d(collar_mesh),
                MeshMaterial3d(collar_material),
                Transform::from_xyz(0.0, 0.45, 0.10),
                Name::new("Collar"),
            ));
        }
        spawn_light(&mut offscreen, Vec3::new(0.2, 0.8, 0.6), false);
        capture_save(&mut offscreen, file_name)
    };

    let contact_off =
        render_collar_scene(AnimeQualityPreset::PcHigh, false, "face03_contact_off.png");
    let contact_on = render_collar_scene(AnimeQualityPreset::PcHigh, true, "face03_contact_on.png");
    let contact_web_low = render_collar_scene(
        AnimeQualityPreset::WebLow,
        true,
        "face03_contact_web_low.png",
    );

    let under_collar = PixelRegion::new(70, 96, 116, 28);
    let far_bottom = PixelRegion::new(40, 200, 176, 32);
    let background = PixelRegion::new(4, 4, 24, 24);
    let contact_delta = max_channel_delta_in_region(&contact_off, &contact_on, under_collar);
    let darkened = darkened_pixel_count(&contact_off, &contact_on, 6.0);
    let far_delta = max_channel_delta_in_region(&contact_off, &contact_on, far_bottom);
    let background_delta = max_channel_delta_in_region(&contact_off, &contact_on, background);
    println!(
        "[face03] contact dark_pixels={darkened} under_collar_delta={contact_delta:.2} \
         far_delta={far_delta:.2} background_delta={background_delta:.2}"
    );
    assert!(
        contact_delta > 10.0,
        "ContactShadows must visibly darken geometry near the collar, got delta {contact_delta:.2}"
    );
    assert!(
        darkened > 80,
        "contact shadow must cover a visible pixel area, got {darkened}"
    );
    assert!(
        far_delta <= 2.0,
        "region far from the collar must stay unchanged, got delta {far_delta:.2}"
    );
    assert!(
        background_delta <= 2.0,
        "background must stay unchanged, got delta {background_delta:.2}"
    );
    let web_low_delta =
        max_channel_delta_in_region(&contact_off, &contact_web_low, PixelRegion::full(256, 256));
    assert!(
        web_low_delta <= 1.0,
        "WebLow must disable contact shadows completely, got delta {web_low_delta:.2}"
    );

    // -----------------------------------------------------------------------
    // 2. Character skull/hair does not dirty the face while casting is on;
    //    an equivalent StandardMaterial occluder still casts a shadow.
    // -----------------------------------------------------------------------
    let render_self_shadow_scene = |occluder: Option<&'static str>, file_name: &str| {
        let mut offscreen =
            new_contact_offscreen(config.clone(), AnimeQualityPreset::PcHigh, false);
        let face_mesh = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.8, 0.9));
        let occluder_mesh = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(1.2, 1.2));
        let face_material = {
            let world = offscreen.app.world_mut();
            make_anime_material(
                world,
                [214, 176, 166, 255],
                AnimeMaterialKind::Face,
                Some(split_sdf_image(255, 255)),
                Some(two_tone_ramp_image()),
            )
        };
        {
            let world = offscreen.app.world_mut();
            world.spawn((
                Mesh3d(face_mesh),
                MeshMaterial3d(face_material),
                Name::new("Face"),
            ));
            if let Some(kind) = occluder {
                let material = if kind == "character" {
                    let hair_material = make_anime_material(
                        world,
                        [196, 48, 56, 255],
                        AnimeMaterialKind::Hair,
                        None,
                        None,
                    );
                    world.spawn((
                        Mesh3d(occluder_mesh.clone()),
                        MeshMaterial3d(hair_material),
                        AnimeHairPart,
                        Transform::from_translation(Vec3::new(1.0, 0.25, 0.4).normalize() * 2.0)
                            .looking_at(Vec3::ZERO, Vec3::Y),
                        Name::new("SkullHairOccluder"),
                    ));
                    None
                } else {
                    Some(standard_material(world, Color::srgb(0.2, 0.18, 0.22)))
                };
                if let Some(material) = material {
                    world.spawn((
                        Mesh3d(occluder_mesh),
                        MeshMaterial3d(material),
                        Transform::from_translation(Vec3::new(1.0, 0.25, 0.4).normalize() * 2.0)
                            .looking_at(Vec3::ZERO, Vec3::Y),
                        Name::new("StandardOccluder"),
                    ));
                }
            }
        }
        spawn_light(&mut offscreen, Vec3::new(1.0, 0.25, 0.4), true);
        capture_save(&mut offscreen, file_name)
    };

    let face_only = render_self_shadow_scene(None, "face03_self_shadow_face_only.png");
    let face_with_character = render_self_shadow_scene(
        Some("character"),
        "face03_self_shadow_character_occluder.png",
    );
    let face_with_standard =
        render_self_shadow_scene(Some("standard"), "face03_self_shadow_standard_occluder.png");

    let face_region = PixelRegion::new(64, 64, 128, 128);
    let character_self_delta =
        max_channel_delta_in_region(&face_only, &face_with_character, face_region);
    let standard_shadow_delta =
        max_channel_delta_in_region(&face_only, &face_with_standard, face_region);
    println!(
        "[face03] self_shadow character_delta={character_self_delta:.2} \
         standard_control_delta={standard_shadow_delta:.2}"
    );
    assert!(
        character_self_delta <= 2.0,
        "character skull/hair must not dirty the face, got delta {character_self_delta:.2}"
    );
    assert!(
        standard_shadow_delta > 8.0,
        "control StandardMaterial occluder must still cast a shadow onto the face, \
         got delta {standard_shadow_delta:.2}"
    );

    // -----------------------------------------------------------------------
    // 3. External building shadow falls on the face; the FaceSDF-shadowed
    //    half is not double-darkened to black.
    // -----------------------------------------------------------------------
    let render_external_scene = |with_building: bool, file_name: &str| {
        let mut offscreen =
            new_contact_offscreen(config.clone(), AnimeQualityPreset::PcHigh, false);
        let face_mesh = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.8, 0.9));
        let building_mesh = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(1.2, 1.2));
        let face_material = {
            let world = offscreen.app.world_mut();
            make_anime_material(
                world,
                [214, 176, 166, 255],
                AnimeMaterialKind::Face,
                Some(split_sdf_image(0, 255)),
                Some(two_tone_ramp_image()),
            )
        };
        {
            let world = offscreen.app.world_mut();
            world.spawn((
                Mesh3d(face_mesh),
                MeshMaterial3d(face_material),
                Name::new("Face"),
            ));
            if with_building {
                let building_material = standard_material(world, Color::srgb(0.28, 0.26, 0.3));
                let light_dir = Vec3::new(-1.0, 0.2, 0.35).normalize();
                world.spawn((
                    Mesh3d(building_mesh),
                    MeshMaterial3d(building_material),
                    Transform::from_translation(light_dir * 2.2).looking_at(Vec3::ZERO, Vec3::Y),
                    Name::new("BuildingSlab"),
                ));
            }
        }
        // Light from -X: FaceSDF s = 0.5, screen-left SDF threshold 0 (shadow),
        // screen-right SDF threshold 1 (lit).
        spawn_light(&mut offscreen, Vec3::new(-1.0, 0.2, 0.35), true);
        capture_save(&mut offscreen, file_name)
    };

    let building_off = render_external_scene(false, "face03_external_building_off.png");
    let building_on = render_external_scene(true, "face03_external_building_on.png");

    let sdf_shadow_region = PixelRegion::new(60, 80, 56, 96);
    let sdf_lit_region = PixelRegion::new(140, 80, 56, 96);
    let left_before = region_luminance(&building_off, sdf_shadow_region);
    let left_after = region_luminance(&building_on, sdf_shadow_region);
    let right_before = region_luminance(&building_off, sdf_lit_region);
    let right_after = region_luminance(&building_on, sdf_lit_region);
    let left_delta = max_channel_delta_in_region(&building_off, &building_on, sdf_shadow_region);
    let right_darkening = right_before - right_after;
    println!(
        "[face03] external SDF-shadow half {left_before:.2}->{left_after:.2} (max_delta {left_delta:.2}); \
         SDF-lit half {right_before:.2}->{right_after:.2} (darkening {right_darkening:.2})"
    );
    assert!(
        right_darkening > 8.0,
        "external building shadow must darken the lit face half, got {right_darkening:.2}"
    );
    assert!(
        left_delta <= 2.0,
        "FaceSDF-shadowed half must not be double-darkened by the external shadow, \
         got delta {left_delta:.2}"
    );
    assert!(
        left_after > 20.0 && right_after > 20.0,
        "external shadow must not crush the face to dead black \
         (left {left_after:.2}, right {right_after:.2})"
    );

    // PNG artifact reload sanity.
    let reloaded = common::offscreen::load_png(offscreen_output_path("face03_contact_on.png"))
        .expect("contact shadow PNG should reload");
    assert_eq!((reloaded.width, reloaded.height), (256, 256));

    bevy_hoyo_npr::set_global_render_features(bevy_hoyo_npr::AnimeRenderFeatures::default());

    let errors = capture.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[face03] captured ERROR log: {error}");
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
