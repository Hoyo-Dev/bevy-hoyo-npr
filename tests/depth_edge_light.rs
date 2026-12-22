//! CPU unit tests and GPU offscreen validation for `OUT-02`
//! (`AnimeCameraPreset` + screen-space depth edge light).
//!
//! CPU tests run in the default gate. GPU tests are `#[ignore]`d and run with
//! `.\scripts\check.ps1 -Gpu`.

mod common;

use std::sync::{Arc, Mutex};

use bevy::{
    app::{App, PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, RenderAssetUsages},
    camera::{CameraPlugin, RenderTarget},
    core_pipeline::{
        CorePipelinePlugin,
        prepass::{DepthPrepass, NormalPrepass},
        tonemapping::{DebandDither, Tonemapping},
    },
    diagnostic::FrameCountPlugin,
    ecs::system::RunSystemOnce,
    gizmos::GizmoPlugin,
    gltf::GltfPlugin,
    image::ImagePlugin,
    light::LightPlugin,
    log::tracing::{
        self, Event as TracingEvent, Subscriber,
        field::{Field, Visit},
    },
    log::tracing_subscriber::prelude::*,
    mesh::MeshPlugin,
    pbr::PbrPlugin,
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
    ANIME_MSAA_CONFLICT, AnimeCameraPreset, AnimeCameraPresetPlugin, AnimeCharacterMaterial,
    AnimeCharacterPlugin, AnimeMaterialConfig, AnimePreset, AnimeQualityPreset,
    AnimeRenderFeatures, apply_anime_camera_preset_system, edge_light_depth_threshold,
    edge_light_depth_weight, edge_light_falloff, edge_light_offset_pixels, edge_light_pixel_offset,
    edge_light_pixel_scale, edge_light_screen_direction, set_global_render_features,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, offscreen_output_path,
};

// ---------------------------------------------------------------------------
// CPU unit tests
// ---------------------------------------------------------------------------

#[test]
fn edge_light_offset_and_threshold_cpu_reference() {
    // Screen pixel offset scales by view-space depth and clamps at both ends.
    assert!((edge_light_pixel_scale(5.0) - 1.0).abs() < 1e-6);
    assert!((edge_light_offset_pixels(5.0) - 1.5).abs() < 1e-6);
    assert!(edge_light_offset_pixels(2.0) < edge_light_offset_pixels(5.0));
    assert!(edge_light_offset_pixels(5.0) < edge_light_offset_pixels(10.0));
    assert_eq!(edge_light_pixel_scale(0.01), 0.5);
    assert_eq!(edge_light_pixel_scale(1000.0), 3.0);

    // Depth threshold scales linearly above the minimum floor.
    assert_eq!(edge_light_depth_threshold(0.0), 0.01);
    assert_eq!(edge_light_depth_threshold(0.4), 0.01);
    assert!((edge_light_depth_threshold(5.0) - 0.1).abs() < 1e-6);
    assert!(edge_light_depth_threshold(10.0) > edge_light_depth_threshold(5.0));

    // Normal projection produces a unit screen direction with an up fallback.
    let dir = edge_light_screen_direction([0.0, 2.0, -1.0]);
    assert!((dir[0]).abs() < 1e-6);
    assert!((dir[1] - 1.0).abs() < 1e-6);
    assert_eq!(edge_light_screen_direction([0.0, 0.0, -1.0]), [0.0, 1.0]);
    let offset = edge_light_pixel_offset(5.0, [0.0, 2.0, -1.0]);
    assert!((offset[0]).abs() < 1e-6);
    assert!((offset[1] - 1.5).abs() < 1e-6);

    // Flat/continuous surfaces produce zero weight; background jumps saturate.
    assert_eq!(edge_light_depth_weight(-5.0, Some(-5.0), 5.0), 0.0);
    assert_eq!(edge_light_depth_weight(-5.0, Some(-5.05), 5.0), 0.0);
    assert_eq!(edge_light_depth_weight(-5.0, Some(-8.0), 5.0), 1.0);
    assert_eq!(edge_light_depth_weight(-5.0, None, 5.0), 1.0);

    // Light mask and Fresnel modulation remain bounded in [0, 1].
    let lit = edge_light_falloff(1.0, 1.0, 1.0);
    let grazed = edge_light_falloff(1.0, 1.0, 0.0);
    assert!(lit >= 0.0 && grazed <= 1.0 && grazed > lit);
    assert_eq!(edge_light_falloff(0.0, 1.0, 0.0), 0.0);
}

#[derive(Clone, Default)]
struct LogCapture(Arc<Mutex<Vec<String>>>);

struct FieldVisitor(String);

impl Visit for FieldVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0.push_str(value);
        } else {
            self.0.push_str(&format!(" {}={value}", field.name()));
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0.push_str(&format!("{value:?}"));
        } else {
            self.0.push_str(&format!(" {}={value:?}", field.name()));
        }
    }
}

impl<S> bevy::log::tracing_subscriber::Layer<S> for LogCapture
where
    S: Subscriber + for<'a> bevy::log::tracing_subscriber::registry::LookupSpan<'a>,
{
    fn on_event(
        &self,
        event: &TracingEvent<'_>,
        _context: bevy::log::tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut visitor = FieldVisitor(String::new());
        event.record(&mut visitor);
        if let Ok(mut records) = self.0.lock() {
            records.push(format!(
                "[{}] target={} {}",
                event.metadata().level(),
                event.metadata().target(),
                visitor.0
            ));
        }
    }
}

#[test]
fn camera_preset_default_assembly_and_quality_override() {
    let mut app = App::new();
    app.add_plugins(AnimeCameraPresetPlugin);
    assert_eq!(
        *app.world().resource::<AnimeQualityPreset>(),
        AnimeQualityPreset::PcHigh,
        "plugin installs the PcHigh default quality resource"
    );

    // Default PcHigh camera: all baseline components assembled, flags intact.
    let camera = app
        .world_mut()
        .spawn((Camera3d::default(), AnimeCameraPreset::default(), Msaa::Off))
        .id();
    app.world_mut()
        .run_system_once(apply_anime_camera_preset_system)
        .expect("preset system runs");
    let world = app.world();
    assert_eq!(world.get::<Msaa>(camera), Some(&Msaa::Off));
    assert_eq!(world.get::<Tonemapping>(camera), Some(&Tonemapping::Linear));
    assert!(world.get::<DepthPrepass>(camera).is_some());
    assert!(world.get::<NormalPrepass>(camera).is_some());
    assert!(world.get::<bevy::pbr::ContactShadows>(camera).is_some());
    let preset = world.get::<AnimeCameraPreset>(camera).unwrap();
    assert!(preset.enable_depth_edge_light);
    assert!(preset.enable_hair_shadow);
    assert!(preset.enable_eyebrow_overlay);
    assert!(preset.enable_outline);
    assert!(preset.enable_contact_shadows);
    assert!(preset.enable_character_posm);
    assert!(preset.enable_logc_lut);
    assert!(preset.logc_lut.is_none());

    // Global resource change applies when the camera has no quality component.
    app.world_mut()
        .insert_resource(AnimeQualityPreset::MobileMedium);
    let medium_camera = app
        .world_mut()
        .spawn((Camera3d::default(), AnimeCameraPreset::default()))
        .id();
    app.world_mut()
        .run_system_once(apply_anime_camera_preset_system)
        .expect("preset system runs");
    let world = app.world();
    assert_eq!(world.get::<Msaa>(medium_camera), Some(&Msaa::Off));
    assert!(world.get::<DepthPrepass>(medium_camera).is_some());
    assert!(world.get::<NormalPrepass>(medium_camera).is_some());
    let medium = world.get::<AnimeCameraPreset>(medium_camera).unwrap();
    assert!(medium.enable_depth_edge_light);
    assert!(medium.enable_contact_shadows);
    assert!(
        medium.enable_hair_shadow,
        "MobileMedium keeps the hair shadow master switch for the proxy pass"
    );
    assert!(!medium.enable_eyebrow_overlay);
    assert!(!medium.enable_character_posm);

    // Per-camera quality component overrides the global resource.
    let high_camera = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            AnimeCameraPreset::default(),
            AnimeQualityPreset::PcHigh,
        ))
        .id();
    app.world_mut()
        .run_system_once(apply_anime_camera_preset_system)
        .expect("preset system runs");
    let world = app.world();
    assert_eq!(
        world.get::<AnimeQualityPreset>(high_camera),
        Some(&AnimeQualityPreset::PcHigh),
        "per-camera quality component must be stored on the camera entity"
    );
    assert!(world.get::<DepthPrepass>(high_camera).is_some());
    assert!(world.get::<NormalPrepass>(high_camera).is_some());
    let high = world.get::<AnimeCameraPreset>(high_camera).unwrap();
    assert_eq!(
        (
            high.enable_depth_edge_light,
            high.enable_hair_shadow,
            high.enable_eyebrow_overlay
        ),
        (true, true, true),
        "camera quality component must override the global resource"
    );
}

#[test]
fn msaa_conflict_logs_and_downgrades_prepass_features() {
    let capture = LogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(capture.clone());

    let mut app = App::new();
    app.add_plugins(AnimeCameraPresetPlugin);
    let camera = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            AnimeCameraPreset::default(),
            Msaa::Sample4,
        ))
        .id();

    let _guard = tracing::subscriber::set_default(subscriber);
    app.world_mut()
        .run_system_once(apply_anime_camera_preset_system)
        .expect("preset system runs");
    drop(_guard);

    let world = app.world();
    let preset = world.get::<AnimeCameraPreset>(camera).unwrap();
    assert!(
        !preset.enable_depth_edge_light,
        "MSAA conflict disables depth edge light"
    );
    assert!(
        !preset.enable_hair_shadow,
        "MSAA conflict disables hair shadow"
    );
    // Remaining passes continue to use the default convention.
    assert!(world.get::<DepthPrepass>(camera).is_some());
    assert!(world.get::<NormalPrepass>(camera).is_some());
    assert_eq!(world.get::<Msaa>(camera), Some(&Msaa::Off));
    assert_eq!(world.get::<Tonemapping>(camera), Some(&Tonemapping::Linear));

    let records = capture.0.lock().expect("log mutex");
    assert!(
        records
            .iter()
            .any(|record| record.contains(ANIME_MSAA_CONFLICT)),
        "expected `{ANIME_MSAA_CONFLICT}` diagnostic, got: {records:#?}"
    );

    // A second application is stable and does not panic or relog.
    drop(records);
    let before = capture.0.lock().unwrap().len();
    let capture2 = LogCapture::default();
    let subscriber2 = bevy::log::tracing_subscriber::registry().with(capture2.clone());
    let _guard = tracing::subscriber::set_default(subscriber2);
    app.world_mut()
        .run_system_once(apply_anime_camera_preset_system)
        .expect("preset system runs again");
    drop(_guard);
    assert_eq!(capture.0.lock().unwrap().len(), before);
    assert!(capture2.0.lock().unwrap().is_empty());
}

#[test]
fn web_low_quality_omits_prepasses_and_disables_edge_light() {
    let mut app = App::new();
    app.insert_resource(AnimeQualityPreset::WebLow);
    app.add_plugins(AnimeCameraPresetPlugin);
    // Re-insert WebLow after plugin defaults, mirroring a global quality switch.
    app.insert_resource(AnimeQualityPreset::WebLow);

    let camera = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            AnimeCameraPreset::default(),
            Msaa::Sample4,
        ))
        .id();
    app.update();

    let world = app.world();
    let preset = world.get::<AnimeCameraPreset>(camera).unwrap();
    assert!(!preset.enable_depth_edge_light);
    assert!(!preset.enable_hair_shadow);
    assert!(!preset.enable_contact_shadows);
    assert!(!preset.enable_character_posm);
    assert!(!preset.enable_logc_lut);
    assert!(preset.enable_outline, "WebLow keeps the basic outline");
    assert_eq!(world.get::<Msaa>(camera), Some(&Msaa::Off));
    assert_eq!(world.get::<Tonemapping>(camera), Some(&Tonemapping::Linear));
    assert!(
        world.get::<DepthPrepass>(camera).is_none(),
        "WebLow must not mount DepthPrepass"
    );
    assert!(
        world.get::<NormalPrepass>(camera).is_none(),
        "WebLow must not mount NormalPrepass"
    );
    assert!(world.get::<bevy::pbr::ContactShadows>(camera).is_none());
}

// ---------------------------------------------------------------------------
// GPU offscreen test
// ---------------------------------------------------------------------------

fn new_edge_light_offscreen(config: OffscreenConfig) -> OffscreenApp {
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
    // `AnimeCharacterPlugin` composes `AnimeCameraPresetPlugin` exactly once.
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
    println!(
        "[depth_edge_light] wgpu backend={} adapter={} device_type={} driver={}",
        adapter.backend, adapter.adapter, adapter.device_type, adapter.driver
    );

    let mut image = Image::new_target_texture(
        config.width,
        config.height,
        TextureFormat::Rgba8UnormSrgb,
        None,
    );
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let target = app.world_mut().resource_mut::<Assets<Image>>().add(image);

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
        AnimeCameraPreset::default(),
        Transform::from_xyz(0.0, 0.0, config.camera_distance).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    OffscreenApp {
        app,
        target,
        config,
        adapter,
    }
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

fn render_edge_light_scene(
    edge_light_enabled: bool,
    include_alpha_discard: bool,
    file_name: &str,
) -> CapturedImage {
    set_global_render_features(AnimeRenderFeatures {
        depth_edge_light: edge_light_enabled,
        hair_shadow: false,
    });

    let mut offscreen = new_edge_light_offscreen(OffscreenConfig {
        width: 256,
        height: 256,
        clear_color: Color::srgb_u8(10, 16, 32),
        camera_distance: 5.0,
        ..default()
    });

    let (base_color, ramp_lut, packed_map_a, packed_map_b) = {
        let mut images = offscreen.app.world_mut().resource_mut::<Assets<Image>>();
        let base_color = images.add(solid_image(
            [70, 82, 108, 255],
            TextureFormat::Rgba8UnormSrgb,
        ));
        let ramp_lut = images.add(solid_image([255, 255, 255, 255], TextureFormat::Rgba8Unorm));
        // ILM.B = 0 disables the hard specular lobe so flat interiors stay stable.
        let packed_map_a = images.add(solid_image([255, 255, 0, 0], TextureFormat::Rgba8Unorm));
        let packed_map_b = images.add(solid_image([128, 128, 128, 255], TextureFormat::Rgba8Unorm));
        (base_color, ramp_lut, packed_map_a, packed_map_b)
    };

    let material = AnimeCharacterMaterial::new(
        AnimePreset::GenshinClassic,
        AnimeMaterialConfig::default(),
        base_color,
        None,
        Some(packed_map_a),
        Some(packed_map_b),
        ramp_lut,
        None,
    );
    let material_handle = offscreen
        .app
        .world_mut()
        .resource_mut::<Assets<AnimeCharacterMaterial>>()
        .add(material);

    let sphere_mesh = offscreen
        .app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(Sphere::new(0.95).mesh().uv(64, 32));
    let background_material = offscreen
        .app
        .world_mut()
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial {
            base_color: Color::srgb(0.05, 0.08, 0.16),
            perceptual_roughness: 1.0,
            metallic: 0.0,
            ..default()
        });
    let background_mesh = offscreen
        .app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(Cuboid::new(16.0, 16.0, 0.2));

    offscreen
        .app
        .world_mut()
        .spawn((Mesh3d(sphere_mesh), MeshMaterial3d(material_handle)));
    offscreen.app.world_mut().spawn((
        Mesh3d(background_mesh),
        MeshMaterial3d(background_material),
        Transform::from_xyz(0.0, 0.0, -3.5),
    ));

    let light_dir = Vec3::new(0.35, 0.45, 1.0).normalize();
    offscreen.app.world_mut().spawn((
        DirectionalLight {
            illuminance: 10_000.0,
            shadow_maps_enabled: false,
            ..default()
        },
        Transform::from_translation(light_dir * 10.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    if include_alpha_discard {
        // Partially transparent masked quad in front of the character; the
        // prepass MUST_DISCARD path executes for this StandardMaterial while
        // DepthPrepass/NormalPrepass are active.
        let alpha_texture = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new(
                Extent3d {
                    width: 2,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                vec![255, 40, 40, 0, 40, 255, 80, 255],
                TextureFormat::Rgba8UnormSrgb,
                RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
            ));
        let masked_material = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color: Color::WHITE,
                base_color_texture: Some(alpha_texture),
                alpha_mode: AlphaMode::Mask(0.5),
                ..default()
            });
        let quad_mesh = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(Cuboid::new(2.4, 0.5, 0.05));
        offscreen.app.world_mut().spawn((
            Mesh3d(quad_mesh),
            MeshMaterial3d(masked_material),
            Transform::from_xyz(0.0, -1.15, 1.2),
        ));
    }

    let image = offscreen
        .capture()
        .unwrap_or_else(|err| panic!("edge light capture failed: {err}"));
    let output = offscreen_output_path(file_name);
    image
        .save_png(&output)
        .unwrap_or_else(|err| panic!("failed to save {}: {err}", output.display()));
    println!(
        "[depth_edge_light] saved {} (edge_light_enabled={edge_light_enabled}, alpha_discard={include_alpha_discard})",
        output.display()
    );
    image
}

fn luminance(pixel: [u8; 4]) -> f32 {
    0.2126 * f32::from(pixel[0]) + 0.7152 * f32::from(pixel[1]) + 0.0722 * f32::from(pixel[2])
}

fn region_max_channel_delta(
    a: &CapturedImage,
    b: &CapturedImage,
    x0: u32,
    y0: u32,
    size: u32,
) -> f32 {
    let mut max_delta = 0.0f32;
    for y in y0..y0 + size {
        for x in x0..x0 + size {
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

fn is_wgpu_validation_error(record: &str) -> bool {
    let lower = record.to_lowercase();
    if !lower.contains("wgpu") && !lower.contains("validation error") {
        return false;
    }
    lower.contains("validation") || lower.contains("error") || lower.contains("invalid")
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn depth_edge_light_gpu_offscreen() {
    let capture = LogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(capture.clone());
    let _ = tracing::subscriber::set_global_default(subscriber);

    // 1. Enabled vs disabled comparison on a silhouetted foreground character.
    let off = render_edge_light_scene(false, false, "depth_edge_light_off.png");
    let on = render_edge_light_scene(true, false, "depth_edge_light_on.png");
    assert_eq!((off.width, off.height), (256, 256));
    assert_eq!((on.width, on.height), (256, 256));

    let mut brightened_pixels = 0usize;
    let mut max_delta = 0.0f32;
    let mut total_edge_gain = 0.0f32;
    for y in 0..off.height {
        for x in 0..off.width {
            let po = off.pixel(x, y).unwrap();
            let pn = on.pixel(x, y).unwrap();
            let delta = luminance(pn) - luminance(po);
            if delta > 12.0 {
                brightened_pixels += 1;
                total_edge_gain += delta;
            }
            max_delta = max_delta.max(delta);
        }
    }
    let mean_edge_gain = if brightened_pixels > 0 {
        total_edge_gain / brightened_pixels as f32
    } else {
        0.0
    };
    println!(
        "[depth_edge_light] brightened_pixels={brightened_pixels} max_delta={max_delta:.2} mean_edge_gain={mean_edge_gain:.2}"
    );
    assert!(
        brightened_pixels >= 100,
        "depth discontinuity rim should brighten many pixels, got {brightened_pixels}"
    );
    assert!(
        max_delta >= 30.0,
        "depth edge light must significantly brighten the rim (max delta {max_delta:.2})"
    );
    assert!(
        mean_edge_gain >= 15.0,
        "mean brightened rim gain {mean_edge_gain:.2} is too small"
    );

    // Flat interior region around the sphere center: no false brightening.
    let flat_max_delta = region_max_channel_delta(&on, &off, 112, 112, 32);
    println!("[depth_edge_light] flat interior max channel delta={flat_max_delta:.2}");
    assert!(
        flat_max_delta <= 3.0,
        "flat interior region must not be brightened (max delta {flat_max_delta:.2})"
    );

    // Background (StandardMaterial) corner region is unaffected.
    let background_max_delta = region_max_channel_delta(&on, &off, 4, 4, 24);
    println!("[depth_edge_light] background max channel delta={background_max_delta:.2}");
    assert!(
        background_max_delta <= 2.0,
        "background standard material must not receive character edge light (max delta {background_max_delta:.2})"
    );

    // 2. Prepass alpha discard scene renders without wgpu validation errors.
    let discard_scene = render_edge_light_scene(true, true, "depth_edge_light_alpha_discard.png");
    assert_eq!((discard_scene.width, discard_scene.height), (256, 256));

    let records = capture.0.lock().expect("log capture mutex");
    let wgpu_errors: Vec<&String> = records
        .iter()
        .filter(|record| is_wgpu_validation_error(record))
        .collect();
    assert!(
        wgpu_errors.is_empty(),
        "expected no wgpu validation errors, got: {wgpu_errors:#?}"
    );
    assert!(
        !records
            .iter()
            .any(|record| record.contains(ANIME_MSAA_CONFLICT)),
        "Msaa::Off scene must not emit ANIME_MSAA_CONFLICT"
    );

    // Restore process-global defaults for any later in-process tests.
    set_global_render_features(AnimeRenderFeatures::default());
}
