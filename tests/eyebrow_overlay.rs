//! `FACE-01` independent depth-stencil eyebrow overlay verification.
//!
//! CPU tests cover `StencilSupport::Disabled` handling and the stable
//! `ANIME_STENCIL_UNSUPPORTED` diagnostic, camera-resolution depth-stencil
//! target rebuild logic, marker/stencil-reference/no-automatic-batching
//! filtering, and `MinimalPlugins` plugin registration. The ignored GPU test
//! mounts [`EyebrowOverlayPlugin`] offscreen and verifies:
//! - eyebrows remain visible over opaque `AnimeHairPart` bangs;
//! - a closer non-hair occluder ("hand") still blocks the eyebrows (stencil 0);
//! - orbiting behind the character hides the eyebrows (back-face culling);
//! - zero wgpu validation errors and PNG output under `tests/output/`.

mod common;

use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use bevy::{
    app::{PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, RenderAssetUsages},
    camera::{CameraPlugin, RenderTarget},
    core_pipeline::{
        CorePipelinePlugin,
        tonemapping::{DebandDither, Tonemapping},
    },
    diagnostic::FrameCountPlugin,
    gizmos::GizmoPlugin,
    gltf::GltfPlugin,
    image::ImagePlugin,
    light::LightPlugin,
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
    math::Vec3,
    mesh::{Indices, Mesh, Mesh3d, MeshPlugin, PrimitiveTopology},
    pbr::{MeshMaterial3d, PbrPlugin, StandardMaterial},
    prelude::*,
    render::{
        RenderPlugin,
        batching::NoAutomaticBatching,
        render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages},
        renderer::RenderAdapterInfo,
    },
    time::TimePlugin,
    transform::TransformPlugin,
};
use bevy_hoyo_npr::{
    ANIME_EYEBROW_OVERLAY_DEBUG_COLOR, ANIME_EYEBROW_SHADER_PATH,
    ANIME_STENCIL_UNSUPPORTED_DIAGNOSTIC, AnimeCharacterMaterial, AnimeEyebrowOverlay,
    AnimeEyebrowOverlaySettings, AnimeHairPart, AnimeMaterialConfig, AnimeMaterialPlugin,
    AnimePreset, AnimeRenderSet, EYEBROW_OVERLAY_DEPTH_CLEAR, EYEBROW_OVERLAY_STENCIL_CLEAR,
    EYEBROW_OVERLAY_STENCIL_REFERENCE, EyebrowOverlayPlugin, StencilSupport,
    eyebrow_entity_needs_no_automatic_batching, eyebrow_mask_entity_selected,
    eyebrow_overlay_entity_selected, eyebrow_overlay_stencil_diagnostic,
    eyebrow_overlay_stencil_warning_once, eyebrow_overlay_target_requires_rebuild,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion, load_png,
    offscreen_output_path,
};

const BACKGROUND_RGB: [u8; 3] = [16, 32, 72];

#[test]
fn eyebrow_overlay_plugin_builds_with_minimal_plugins() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, EyebrowOverlayPlugin));
    app.configure_sets(
        Update,
        (
            AnimeRenderSet::PrepassHairMask,
            AnimeRenderSet::Outline,
            AnimeRenderSet::EyebrowOverlay,
            AnimeRenderSet::ShadowFeatures,
            AnimeRenderSet::PostLogcLut,
        ),
    );
    app.update();

    // Frozen component defaults.
    let overlay = AnimeEyebrowOverlay;
    assert_eq!(format!("{overlay:?}"), "AnimeEyebrowOverlay");
    let hair = AnimeHairPart;
    assert_eq!(format!("{hair:?}"), "AnimeHairPart");

    // Frozen shader path / stencil constants.
    assert_eq!(
        ANIME_EYEBROW_SHADER_PATH,
        "embedded://bevy_hoyo_npr/shaders/eyebrow_overlay.wesl"
    );
    assert_eq!(
        ANIME_STENCIL_UNSUPPORTED_DIAGNOSTIC,
        "ANIME_STENCIL_UNSUPPORTED"
    );
    assert_eq!(EYEBROW_OVERLAY_STENCIL_REFERENCE, 1);
    assert_eq!(EYEBROW_OVERLAY_DEPTH_CLEAR, 0.0);
    assert_eq!(EYEBROW_OVERLAY_STENCIL_CLEAR, 0);
    assert_eq!(ANIME_EYEBROW_OVERLAY_DEBUG_COLOR, [0.0, 0.85, 1.0, 0.9]);

    // Selection filters.
    assert!(eyebrow_overlay_entity_selected(true, true));
    assert!(!eyebrow_overlay_entity_selected(false, true));
    assert!(!eyebrow_overlay_entity_selected(true, false));
    assert!(eyebrow_mask_entity_selected(true, false));
    assert!(!eyebrow_mask_entity_selected(false, false));
    assert!(!eyebrow_mask_entity_selected(true, true));

    // NoAutomaticBatching filter + runtime marker insertion.
    assert!(eyebrow_entity_needs_no_automatic_batching(true, false));
    assert!(eyebrow_entity_needs_no_automatic_batching(false, true));
    assert!(eyebrow_entity_needs_no_automatic_batching(true, true));
    assert!(!eyebrow_entity_needs_no_automatic_batching(false, false));

    let (overlay_entity, hair_entity, plain_entity) = {
        let world = app.world_mut();
        (
            world.spawn(AnimeEyebrowOverlay).id(),
            world.spawn(AnimeHairPart).id(),
            world.spawn_empty().id(),
        )
    };
    app.update();
    {
        let world = app.world();
        assert!(
            world.get::<NoAutomaticBatching>(overlay_entity).is_some(),
            "AnimeEyebrowOverlay entity must receive NoAutomaticBatching"
        );
        assert!(
            world.get::<NoAutomaticBatching>(hair_entity).is_some(),
            "AnimeHairPart entity must receive NoAutomaticBatching"
        );
        assert!(
            world.get::<NoAutomaticBatching>(plain_entity).is_none(),
            "unmarked entities must not receive NoAutomaticBatching"
        );
    }
}

#[test]
fn stencil_disabled_emits_unsupported_diagnostic_once_per_camera_without_panicking() {
    // Disabled branch reports the stable code and never panics.
    assert_eq!(
        eyebrow_overlay_stencil_diagnostic(StencilSupport::Disabled),
        Some("ANIME_STENCIL_UNSUPPORTED")
    );
    assert_eq!(
        eyebrow_overlay_stencil_diagnostic(StencilSupport::Depth32FloatStencil8),
        None
    );
    assert_eq!(
        eyebrow_overlay_stencil_diagnostic(StencilSupport::Depth24PlusStencil8),
        None
    );
    assert_eq!(
        StencilSupport::select_from(false, false),
        StencilSupport::Disabled
    );

    // Warning is emitted at most once per camera.
    let mut warned = std::collections::HashSet::new();
    assert_eq!(
        eyebrow_overlay_stencil_warning_once(StencilSupport::Disabled, &mut warned, 7u32),
        Some("ANIME_STENCIL_UNSUPPORTED")
    );
    assert_eq!(
        eyebrow_overlay_stencil_warning_once(StencilSupport::Disabled, &mut warned, 7u32),
        None,
        "Disabled branch must warn only once per camera"
    );
    assert_eq!(
        eyebrow_overlay_stencil_warning_once(StencilSupport::Disabled, &mut warned, 8u32),
        Some("ANIME_STENCIL_UNSUPPORTED"),
        "a new camera gets its own warning"
    );
    assert_eq!(
        eyebrow_overlay_stencil_warning_once(
            StencilSupport::Depth24PlusStencil8,
            &mut warned,
            9u32
        ),
        None,
        "supported cameras never emit the unsupported diagnostic"
    );

    // Disabled target handling does not panic and requests no texture.
    assert!(!eyebrow_overlay_target_requires_rebuild(
        None,
        None,
        UVec2::new(128, 128),
        StencilSupport::Disabled
    ));
    assert_eq!(StencilSupport::Disabled.texture_format(), None);
}

#[test]
fn eyebrow_overlay_target_rebuilds_on_resolution_or_format_change() {
    let size_a = UVec2::new(256, 256);
    let size_b = UVec2::new(512, 256);
    let d32 = StencilSupport::Depth32FloatStencil8;
    let d24 = StencilSupport::Depth24PlusStencil8;

    assert!(eyebrow_overlay_target_requires_rebuild(
        None, None, size_a, d32
    ));
    assert!(!eyebrow_overlay_target_requires_rebuild(
        Some(size_a),
        Some(TextureFormat::Depth32FloatStencil8),
        size_a,
        d32
    ));
    assert!(eyebrow_overlay_target_requires_rebuild(
        Some(size_a),
        Some(TextureFormat::Depth32FloatStencil8),
        size_b,
        d32
    ));
    assert!(eyebrow_overlay_target_requires_rebuild(
        Some(size_a),
        Some(TextureFormat::Depth32FloatStencil8),
        size_a,
        d24
    ));
    assert_eq!(
        d32.texture_format(),
        Some(TextureFormat::Depth32FloatStencil8)
    );
    assert_eq!(
        d24.texture_format(),
        Some(TextureFormat::Depth24PlusStencil8)
    );
}

/// Builds a headless offscreen harness with [`EyebrowOverlayPlugin`] installed
/// before plugin finish (mirrors `OffscreenApp::new`).
fn new_eyebrow_offscreen(config: OffscreenConfig) -> OffscreenApp {
    assert!(
        config.width > 0 && config.height > 0,
        "render target cannot be empty"
    );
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
    app.add_plugins((
        AnimeMaterialPlugin,
        EyebrowOverlayPlugin,
        ScheduleRunnerPlugin::run_once(),
    ));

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
        Transform::from_xyz(0.0, 0.0, config.camera_distance).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    OffscreenApp {
        app,
        target,
        config,
        adapter,
    }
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

fn is_overlay_cyan(pixel: [u8; 4]) -> bool {
    pixel[0] < 130 && pixel[1] > 150 && pixel[2] > 180
}

fn count_overlay_pixels(image: &CapturedImage, region: PixelRegion) -> u32 {
    let mut count = 0;
    for y in region.y..region.y + region.height {
        for x in region.x..region.x + region.width {
            if image.pixel(x, y).is_some_and(is_overlay_cyan) {
                count += 1;
            }
        }
    }
    count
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

fn write_capability_report(lines: &str) -> PathBuf {
    let path = offscreen_output_path("eyebrow_overlay_report.txt");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create tests/output directory");
    }
    fs::write(&path, lines).expect("write eyebrow overlay capability report");
    path
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_eyebrow_overlay_shows_through_bangs_and_respects_occluders_and_culling() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut offscreen = new_eyebrow_offscreen(OffscreenConfig {
        width: 256,
        height: 256,
        clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
        camera_distance: 3.0,
        ..OffscreenConfig::default()
    });

    let camera = {
        let world = offscreen.app.world_mut();
        let mut query = world.query_filtered::<Entity, With<Camera3d>>();
        query.iter(world).next().expect("offscreen camera missing")
    };

    let face_entity = {
        let world = offscreen.app.world_mut();
        let make_material = |world: &mut World, rgb: [u8; 3], double_sided: bool| {
            world
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial {
                    base_color: Color::srgb_u8(rgb[0], rgb[1], rgb[2]),
                    unlit: true,
                    double_sided,
                    cull_mode: None,
                    ..StandardMaterial::default()
                })
        };

        // Face (farther), eyebrow overlay (middle), bangs `AnimeHairPart`
        // (closer), hand occluder (closest, non-hair).
        let face_mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.8, 0.9));
        let eyebrow_mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.55, 0.18));
        let hair_mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.7, 0.5));
        let hand_mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.12, 0.12));

        let face_material = make_material(world, [255, 220, 210], true);
        let eyebrow_material = make_material(world, [30, 30, 30], false);
        let hair_material = make_material(world, [200, 40, 40], true);
        let hand_material = make_material(world, [40, 200, 80], true);

        let face_entity = world
            .spawn((
                Mesh3d(face_mesh),
                MeshMaterial3d(face_material),
                Transform::from_xyz(0.0, 0.0, 0.0),
                Name::new("Face"),
            ))
            .id();
        world.spawn((
            Mesh3d(eyebrow_mesh),
            MeshMaterial3d(eyebrow_material),
            AnimeEyebrowOverlay,
            Transform::from_xyz(0.0, 0.05, 0.08),
            Name::new("EyebrowOverlay"),
        ));
        world.spawn((
            Mesh3d(hair_mesh),
            MeshMaterial3d(hair_material),
            AnimeHairPart,
            Transform::from_xyz(0.0, 0.1, 0.30),
            Name::new("Bangs"),
        ));
        world.spawn((
            Mesh3d(hand_mesh),
            MeshMaterial3d(hand_material),
            Transform::from_xyz(0.25, 0.05, 0.50),
            Name::new("HandOccluder"),
        ));
        face_entity
    };

    let eyebrow_region = PixelRegion::new(70, 104, 116, 38);
    let hand_region = PixelRegion::new(146, 108, 26, 28);
    let full_region = PixelRegion::full(256, 256);

    // 1. Front view: bangs cover the face/eyebrow in MainPass, but the
    //    eyebrow overlay must composite over the bangs via stencil 1.
    let (front_image, front_path) = offscreen
        .capture_and_save("eyebrow_overlay_front.png")
        .expect("front eyebrow overlay render should succeed");
    assert_eq!(
        front_path,
        offscreen_output_path("eyebrow_overlay_front.png")
    );
    let front_overlay_pixels = count_overlay_pixels(&front_image, eyebrow_region);
    let front_overlay_total = count_overlay_pixels(&front_image, full_region);
    let hair_pixel = front_image.pixel(128, 80).expect("hair pixel in bounds");
    let overlay_pixel = front_image
        .pixel(105, 122)
        .expect("overlay probe pixel in bounds");
    let hand_pixel = front_image
        .pixel(159, 122)
        .expect("hand probe pixel in bounds");
    let hand_overlay_pixels = count_overlay_pixels(&front_image, hand_region);
    println!(
        "[eyebrow_overlay] front overlay pixels: region={front_overlay_pixels} total={front_overlay_total} hair={hair_pixel:?} overlay={overlay_pixel:?} hand={hand_pixel:?} hand_overlay={hand_overlay_pixels}"
    );
    assert!(
        front_overlay_pixels > 500,
        "eyebrow overlay must be visible over bangs, got {front_overlay_pixels} cyan pixels"
    );
    assert!(
        front_overlay_total > 500,
        "overlay pixels must exist in full image, got {front_overlay_total}"
    );
    assert!(
        hair_pixel[0] > 140 && hair_pixel[1] < 110 && hair_pixel[2] < 110,
        "bangs-only pixel should retain hair color, got {hair_pixel:?}"
    );
    assert!(
        is_overlay_cyan(overlay_pixel),
        "eyebrow probe pixel must show overlay color, got {overlay_pixel:?}"
    );
    assert!(
        hand_pixel[1] > 130 && hand_pixel[0] < 130 && hand_pixel[2] < 140,
        "hand-only pixel should retain hand color, got {hand_pixel:?}"
    );
    assert_eq!(
        hand_overlay_pixels, 0,
        "closer non-hair occluder must keep stencil 0 and block eyebrow overlay, got {hand_overlay_pixels} cyan pixels over the hand"
    );

    // 2. Orbit camera behind the character: hide the face occluder so the
    //    double-sided bangs write the stencil mask from behind, then verify
    //    back-face culling on the overlay pipeline still hides the eyebrows.
    {
        let world = offscreen.app.world_mut();
        world
            .entity_mut(camera)
            .insert(Transform::from_xyz(0.0, 0.0, -3.0).looking_at(Vec3::ZERO, Vec3::Y));
        world.entity_mut(face_entity).insert(Visibility::Hidden);
    }
    let (back_image, back_path) = offscreen
        .capture_and_save("eyebrow_overlay_back.png")
        .expect("back-view eyebrow overlay render should succeed");
    assert_eq!(back_path, offscreen_output_path("eyebrow_overlay_back.png"));
    let back_overlay_pixels = count_overlay_pixels(&back_image, full_region);
    let back_hair_pixel = back_image
        .pixel(128, 80)
        .expect("back hair probe pixel in bounds");
    println!(
        "[eyebrow_overlay] back overlay pixels={back_overlay_pixels} hair={back_hair_pixel:?}"
    );
    assert!(
        back_hair_pixel[0] > 140 && back_hair_pixel[1] < 110 && back_hair_pixel[2] < 110,
        "double-sided bangs should remain visible from behind, got {back_hair_pixel:?}"
    );
    assert_eq!(
        back_overlay_pixels, 0,
        "camera behind the character must not show back-facing eyebrow overlay, got {back_overlay_pixels} cyan pixels"
    );

    // Saved PNG artifacts round-trip.
    let reloaded_front = load_png(&front_path).expect("front eyebrow overlay PNG should reload");
    assert_eq!((reloaded_front.width, reloaded_front.height), (256, 256));
    assert!(count_overlay_pixels(&reloaded_front, full_region) > 500);
    load_png(&back_path).expect("back-view eyebrow overlay PNG should reload");

    let report_path = write_capability_report(&format!(
        "backend={}\nadapter={}\nfront_overlay_pixels={}\nfront_overlay_total={}\nhand_overlay_pixels={}\nback_overlay_pixels={}\n",
        offscreen.adapter.backend,
        offscreen.adapter.adapter,
        front_overlay_pixels,
        front_overlay_total,
        hand_overlay_pixels,
        back_overlay_pixels
    ));
    assert!(report_path.is_file());

    // No wgpu validation errors or render-pass errors were logged.
    let errors = captured_errors.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[eyebrow_overlay] captured ERROR log: {error}");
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

/// Non-uniform character-atlas-like texture: the entire border and corners
/// (including `(0, 0)`) are transparent `RGBA=(0,0,0,0)`, while the central UV
/// region `u, v in [0.25, 0.75]` is the target opaque texel color. If the
/// overlay shader drops `out.uv`, every fragment samples `(0, 0)` and is
/// discarded by the alpha cutoff, so the center never shows the target color.
fn atlas_overlay_image(size: u32, center_rgba: [u8; 4]) -> Image {
    assert!(
        size >= 8,
        "atlas must be large enough for a transparent border"
    );
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let low = (size as f32 * 0.25).floor() as u32;
    let high = (size as f32 * 0.75).ceil() as u32;
    for y in low..high {
        for x in low..high {
            let offset = ((y * size + x) * 4) as usize;
            pixels[offset..offset + 4].copy_from_slice(&center_rgba);
        }
    }
    Image::new(
        Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    )
}

fn is_overlay_orange(pixel: [u8; 4]) -> bool {
    pixel[0] > 170 && (60..200).contains(&pixel[1]) && pixel[2] < 120
}

fn is_hair_red(pixel: [u8; 4]) -> bool {
    pixel[0] > 140 && pixel[1] < 110 && pixel[2] < 110
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_textured_eyebrow_overlay_uses_material_texture_and_crops_alpha_zero() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let build_scene = |overlay_center_rgba: [u8; 4]| -> (OffscreenApp, PixelRegion) {
        let mut offscreen = new_eyebrow_offscreen(OffscreenConfig {
            width: 256,
            height: 256,
            clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
            camera_distance: 3.0,
            ..OffscreenConfig::default()
        });
        let world = offscreen.app.world_mut();
        let make_material = |world: &mut World, rgb: [u8; 3]| {
            world
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial {
                    base_color: Color::srgb_u8(rgb[0], rgb[1], rgb[2]),
                    unlit: true,
                    double_sided: true,
                    cull_mode: None,
                    ..StandardMaterial::default()
                })
        };
        let face_mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.8, 0.9));
        let eyebrow_mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.55, 0.18));
        let hair_mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.7, 0.5));
        let face_material = make_material(world, [255, 220, 210]);
        let hair_material = make_material(world, [200, 40, 40]);
        let base_color = world
            .resource_mut::<Assets<Image>>()
            .add(atlas_overlay_image(64, overlay_center_rgba));
        let overlay_material = world.resource_mut::<Assets<AnimeCharacterMaterial>>().add(
            AnimeCharacterMaterial::new(
                AnimePreset::ZzzHybridPbr,
                AnimeMaterialConfig::default(),
                base_color,
                None,
                None,
                None,
                Default::default(),
                None,
            ),
        );
        world.spawn((
            Mesh3d(face_mesh),
            MeshMaterial3d(face_material),
            Transform::from_xyz(0.0, 0.0, 0.0),
        ));
        world.spawn((
            Mesh3d(eyebrow_mesh),
            MeshMaterial3d(overlay_material),
            AnimeEyebrowOverlay,
            Transform::from_xyz(0.0, 0.05, 0.08),
        ));
        world.spawn((
            Mesh3d(hair_mesh),
            MeshMaterial3d(hair_material),
            AnimeHairPart,
            Transform::from_xyz(0.0, 0.1, 0.30),
        ));
        let region = PixelRegion::new(70, 104, 116, 38);
        (offscreen, region)
    };

    // Non-uniform opaque atlas: only the central UV region (u, v in
    // [0.25, 0.75]) carries opaque orange; the `(0, 0)` corner/border is
    // transparent `(0, 0, 0, 0)`. Dropping `out.uv` would sample `(0, 0)` and
    // discard every fragment, hiding the orange center.
    let (mut textured, region) = build_scene([255, 130, 50, 255]);
    let (image, _) = textured
        .capture_and_save("eyebrow_overlay_textured.png")
        .expect("textured eyebrow overlay render should succeed");
    let mut orange = 0u32;
    let mut cyan = 0u32;
    for y in region.y..region.y + region.height {
        for x in region.x..region.x + region.width {
            if let Some(pixel) = image.pixel(x, y) {
                if is_overlay_orange(pixel) {
                    orange += 1;
                }
                if is_overlay_cyan(pixel) {
                    cyan += 1;
                }
            }
        }
    }
    let center_pixel = image
        .pixel(128, 123)
        .expect("center overlay probe in bounds");
    let left_edge_pixel = image.pixel(78, 123).expect("left border probe in bounds");
    let right_edge_pixel = image.pixel(178, 123).expect("right border probe in bounds");
    println!(
        "[eyebrow_overlay] atlas textured overlay orange={orange} cyan={cyan} center={center_pixel:?} left_edge={left_edge_pixel:?} right_edge={right_edge_pixel:?}"
    );
    assert!(
        orange > 300,
        "non-uniform atlas overlay must sample the opaque central UV region over bangs, got {orange} orange pixels"
    );
    assert!(
        is_overlay_orange(center_pixel),
        "center UV region must show the sampled base_color orange, got {center_pixel:?}"
    );
    assert_eq!(
        cyan, 0,
        "textured AnimeEyebrowOverlay must not output the cyan debug color, got {cyan}"
    );
    assert!(
        is_hair_red(left_edge_pixel) && is_hair_red(right_edge_pixel),
        "transparent UV border regions (including (0,0) corner) must be discarded so bangs stay visible, got left={left_edge_pixel:?} right={right_edge_pixel:?}"
    );

    // alpha = 0 atlas: fragment discarded, bangs stay red and no overlay appears.
    let (mut cropped, region) = build_scene([255, 130, 50, 0]);
    let (image, _) = cropped
        .capture_and_save("eyebrow_overlay_alpha_zero.png")
        .expect("alpha-zero eyebrow overlay render should succeed");
    let mut alpha_zero_orange = 0u32;
    for y in region.y..region.y + region.height {
        for x in region.x..region.x + region.width {
            if image.pixel(x, y).is_some_and(is_overlay_orange) {
                alpha_zero_orange += 1;
            }
        }
    }
    let hair_pixel = image.pixel(128, 122).expect("bang probe in bounds");
    println!(
        "[eyebrow_overlay] alpha-zero overlay orange={alpha_zero_orange} bang_pixel={hair_pixel:?}"
    );
    assert_eq!(
        alpha_zero_orange, 0,
        "alpha=0 overlay texels must be discarded, got {alpha_zero_orange} overlay pixels"
    );
    assert!(
        is_hair_red(hair_pixel),
        "bangs must remain visible through alpha=0 overlay, got {hair_pixel:?}"
    );

    let errors = captured_errors.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[eyebrow_overlay] captured ERROR log: {error}");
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

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_dynamic_marker_insertion_takes_effect_without_hiding_entities() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut offscreen = new_eyebrow_offscreen(OffscreenConfig {
        width: 256,
        height: 256,
        clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
        camera_distance: 3.0,
        ..OffscreenConfig::default()
    });
    let (eyebrow_entity, bangs_entity) = {
        let world = offscreen.app.world_mut();
        let make_material = |world: &mut World, rgb: [u8; 3]| {
            world
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial {
                    base_color: Color::srgb_u8(rgb[0], rgb[1], rgb[2]),
                    unlit: true,
                    double_sided: true,
                    cull_mode: None,
                    ..StandardMaterial::default()
                })
        };
        let face_mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.8, 0.9));
        let eyebrow_mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.55, 0.18));
        let hair_mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(quad_mesh(0.7, 0.5));
        let face_material = make_material(world, [255, 220, 210]);
        let eyebrow_material = make_material(world, [30, 30, 30]);
        let hair_material = make_material(world, [200, 40, 40]);
        world.spawn((
            Mesh3d(face_mesh),
            MeshMaterial3d(face_material),
            Transform::from_xyz(0.0, 0.0, 0.0),
        ));
        // Both markers are absent during the warm-up frames.
        let eyebrow_entity = world
            .spawn((
                Mesh3d(eyebrow_mesh),
                MeshMaterial3d(eyebrow_material),
                Transform::from_xyz(0.0, 0.05, 0.08),
            ))
            .id();
        let bangs_entity = world
            .spawn((
                Mesh3d(hair_mesh),
                MeshMaterial3d(hair_material),
                Transform::from_xyz(0.0, 0.1, 0.30),
            ))
            .id();
        (eyebrow_entity, bangs_entity)
    };
    let region = PixelRegion::new(70, 104, 116, 38);

    // Render several frames before any markers exist (first extraction sees
    // normal occluders only).
    offscreen.render_frames(4);
    let before = offscreen
        .capture()
        .expect("pre-marker eyebrow capture should succeed");
    let before_overlay = count_overlay_pixels(&before, region);
    assert_eq!(
        before_overlay, 0,
        "no overlay should be visible before AnimeEyebrowOverlay is inserted, got {before_overlay}"
    );

    // Dynamically insert the markers at runtime.
    {
        let world = offscreen.app.world_mut();
        world.entity_mut(bangs_entity).insert(AnimeHairPart);
        world
            .entity_mut(eyebrow_entity)
            .insert((AnimeEyebrowOverlay, AnimeEyebrowOverlaySettings::default()));
    }
    let (after, _) = offscreen
        .capture_and_save("eyebrow_overlay_dynamic_markers.png")
        .expect("post-marker eyebrow capture should succeed");
    let after_overlay = count_overlay_pixels(&after, region);
    println!(
        "[eyebrow_overlay] dynamic marker overlay pixels before={before_overlay} after={after_overlay}"
    );
    assert!(
        after_overlay > 500,
        "dynamic AnimeHairPart + AnimeEyebrowOverlay insertion must take effect immediately, got {after_overlay}"
    );

    let errors = captured_errors.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[eyebrow_overlay] captured ERROR log: {error}");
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
