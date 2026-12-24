//! OUT-04 production outline look GPU/offscreen tests.
//!
//! Ignored by the default CPU gate; run with `.\scripts\check.ps1 -Gpu`.
//! Verifies constant screen-pixel outline width near vs far camera, zero
//! vertex-color weight suppression, Genshin five-zone palette colors, ZZZ
//! dynamic HSV darkening (non-metal/metal, lit/backlit), StandardMaterial
//! exclusion, zero wgpu validation errors, and PNG artifacts under
//! `tests/output/`.

mod common;

use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use bevy::{
    app::{App, PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetId, AssetPlugin, Assets, RenderAssetUsages},
    camera::{CameraPlugin, RenderTarget, visibility::NoFrustumCulling},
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
    mesh::{Indices, Mesh, MeshPlugin},
    pbr::{MeshMaterial3d, PbrPlugin, StandardMaterial},
    prelude::*,
    render::{
        RenderPlugin,
        mesh::MeshVertexBufferLayouts,
        render_resource::{
            Extent3d, PrimitiveTopology, TextureDimension, TextureFormat, TextureUsages,
        },
        renderer::RenderAdapterInfo,
    },
    time::TimePlugin,
    transform::TransformPlugin,
};
use bevy_hoyo_npr::{
    AnimeCharacterMaterial, AnimeMaterialConfig, AnimeMaterialKind, AnimeMaterialPlugin,
    AnimeOutline, AnimeOutlinePlugin, AnimeOutlineSettings, AnimeOutlineWeightChannel, AnimePreset,
    genshin_outline_color, outline_palette_darken, smooth_normal_attribute, srgb_to_linear_channel,
    srgb_to_linear_rgb, zzz_outline_color,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion, load_png,
    offscreen_output_path,
};

const BACKGROUND_RGB: [u8; 3] = [16, 32, 72];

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

fn assert_no_fatal_errors(captured: &ErrorLogCapture) {
    let errors = captured.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[outline_styled] captured ERROR log: {error}");
    }
    let fatal: Vec<&String> = errors
        .iter()
        .filter(|error| {
            let lower = error.to_ascii_lowercase();
            lower.contains("validation")
                || lower.contains("wgpu")
                || lower.contains("uncaptured")
                || lower.contains("error encountered while rendering")
                || lower.contains("pipeline specialization failed")
        })
        .collect();
    assert!(
        fatal.is_empty(),
        "wgpu validation/rendering errors were logged: {fatal:?}"
    );
}

fn new_outline_styled_offscreen(width: u32, height: u32) -> OffscreenApp {
    let config = OffscreenConfig {
        width,
        height,
        clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
        camera_distance: 5.0,
        ..OffscreenConfig::default()
    };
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
        AnimeOutlinePlugin,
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
    println!(
        "[outline_styled] wgpu backend={} adapter={} device_type={} driver={}",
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
        Transform::from_xyz(0.0, 0.0, config.camera_distance).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    OffscreenApp {
        app,
        target,
        config,
        adapter,
    }
}

fn camera_entity(app: &mut App) -> Entity {
    let world = app.world_mut();
    let mut query = world.query_filtered::<Entity, With<Camera3d>>();
    query.iter(world).next().expect("offscreen camera missing")
}

fn set_camera_distance(app: &mut App, distance: f32) {
    let entity = camera_entity(app);
    *app.world_mut()
        .entity_mut(entity)
        .get_mut::<Transform>()
        .expect("camera Transform missing") =
        Transform::from_xyz(0.0, 0.0, distance).looking_at(Vec3::ZERO, Vec3::Y);
}

fn solid_image(bytes: [u8; 4], format: TextureFormat) -> Image {
    Image::new(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        bytes.to_vec(),
        format,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    )
}

/// Adds an `AnimeCharacterMaterial` with solid 1x1 base/packed/ramp textures.
///
/// `packed_a = [R, G, B, A]` is linear (ZZZ Metallic in G, Genshin zone in A).
fn add_character_material(
    world: &mut World,
    preset: AnimePreset,
    kind: AnimeMaterialKind,
    base_srgb: [u8; 4],
    packed_a: [u8; 4],
) -> Handle<AnimeCharacterMaterial> {
    let base_color = {
        let mut images = world.resource_mut::<Assets<Image>>();
        images.add(solid_image(base_srgb, TextureFormat::Rgba8UnormSrgb))
    };
    let packed_map_a = {
        let mut images = world.resource_mut::<Assets<Image>>();
        images.add(solid_image(packed_a, TextureFormat::Rgba8Unorm))
    };
    let ramp_lut = {
        let mut images = world.resource_mut::<Assets<Image>>();
        images.add(solid_image([255, 255, 255, 255], TextureFormat::Rgba8Unorm))
    };
    let config = AnimeMaterialConfig {
        material_kind: kind,
        ..AnimeMaterialConfig::default()
    };
    let material = AnimeCharacterMaterial::new(
        preset,
        config,
        base_color,
        None,
        Some(packed_map_a),
        None,
        ramp_lut,
        None,
    );
    world
        .resource_mut::<Assets<AnimeCharacterMaterial>>()
        .add(material)
}

/// Outward-wound UV sphere with smooth radial normals and a uniform vertex color.
fn sphere_mesh(radius: f32, segments: u32, rings: u32, color: [f32; 4]) -> Mesh {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut colors = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    for ring in 0..=rings {
        let v = ring as f32 / rings as f32;
        let phi = std::f32::consts::PI * v;
        let sin_phi = phi.sin();
        let cos_phi = phi.cos();
        for segment in 0..=segments {
            let u = segment as f32 / segments as f32;
            let theta = std::f32::consts::TAU * u;
            let normal = [sin_phi * theta.cos(), cos_phi, sin_phi * theta.sin()];
            positions.push([normal[0] * radius, normal[1] * radius, normal[2] * radius]);
            normals.push(normal);
            uvs.push([u, v]);
            colors.push(color);
        }
    }

    let stride = segments + 1;
    for ring in 0..rings {
        for segment in 0..segments {
            let a = ring * stride + segment;
            let b = (ring + 1) * stride + segment;
            let c = ring * stride + segment + 1;
            let d = (ring + 1) * stride + segment + 1;
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

fn add_sphere_mesh(world: &mut World, radius: f32, color: [f32; 4]) -> Handle<Mesh> {
    let mesh = sphere_mesh(radius, 24, 16, color);
    world.resource_mut::<Assets<Mesh>>().add(mesh)
}

#[allow(clippy::too_many_arguments)]
fn spawn_outlined_sphere(
    world: &mut World,
    position: Vec3,
    radius: f32,
    vertex_color: [f32; 4],
    material: Handle<AnimeCharacterMaterial>,
    settings: AnimeOutlineSettings,
) -> Entity {
    let mesh = add_sphere_mesh(world, radius, vertex_color);
    world
        .spawn((
            Mesh3d(mesh),
            MeshMaterial3d(material),
            Transform::from_translation(position),
            AnimeOutline,
            settings,
            Visibility::Visible,
            NoFrustumCulling,
        ))
        .id()
}

fn linear_to_srgb_byte(value: f32) -> u8 {
    let clamped = value.clamp(0.0, 1.0);
    let encoded = if clamped <= 0.003_130_8 {
        clamped * 12.92
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

fn linear_rgb_to_srgb_bytes(color: [f32; 3]) -> [u8; 3] {
    [
        linear_to_srgb_byte(color[0]),
        linear_to_srgb_byte(color[1]),
        linear_to_srgb_byte(color[2]),
    ]
}

fn srgb_byte_to_linear(byte: u8) -> f32 {
    let c = f32::from(byte) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[test]
fn outline_palette_srgb_contract_helpers_decode_without_changing_gpu_path() {
    // `with_outline_palette` keeps the frozen Linear RGB contract.
    let linear = [[0.75_f32, 0.2, 0.35]; 5];
    let material = AnimeCharacterMaterial::new(
        AnimePreset::GenshinClassic,
        AnimeMaterialConfig::default(),
        Default::default(),
        None,
        None,
        None,
        Default::default(),
        None,
    )
    .with_outline_palette(Some(linear));
    assert_eq!(material.outline_palette, Some(linear));

    // Blender sRGB swatch helper decodes each channel on the CPU.
    let srgb = [0.5956_f32, 0.3153, 0.3153];
    let expected = srgb_to_linear_rgb(srgb);
    for (channel, value) in srgb.iter().enumerate() {
        assert!((srgb_to_linear_channel(*value) - expected[channel]).abs() < 1e-7);
    }
    assert!(
        (expected[0] - 0.31396).abs() < 1e-3,
        "expected linear {expected:?}"
    );
    let decoded = material.clone().with_outline_palette_srgb([srgb; 5]);
    assert_eq!(decoded.outline_palette, Some([expected; 5]));

    // Optional lighting darken factor is applied after sRGB -> Linear.
    let scaled = material
        .clone()
        .with_outline_palette_srgb_scaled([srgb; 5], 0.72);
    let expected_scaled = [expected[0] * 0.72, expected[1] * 0.72, expected[2] * 0.72];
    assert_eq!(scaled.outline_palette, Some([expected_scaled; 5]));
    assert_eq!(
        outline_palette_darken([expected; 5], 0.72),
        [expected_scaled; 5]
    );
    // The decoded/scaled palette is darker than passing the same sRGB numbers
    // straight through as Linear (the old bright salmon pink bug).
    assert!(expected_scaled[0] < srgb[0]);
    assert!(expected_scaled[1] < srgb[1]);
}

#[test]
fn outline_color_helper_sets_constant_five_zone_palette_for_zzz() {
    let linear = [0.25_f32, 0.5, 0.75];
    let material = AnimeCharacterMaterial::new(
        AnimePreset::ZzzHybridPbr,
        AnimeMaterialConfig::default(),
        Default::default(),
        None,
        None,
        None,
        Default::default(),
        None,
    );
    assert!(material.outline_palette.is_none());
    let fixed = material.clone().with_outline_color(linear);
    assert_eq!(fixed.outline_palette, Some([linear; 5]));
    assert_eq!(fixed.key(), material.key());

    let cleared = fixed.with_outline_palette(None);
    assert!(cleared.outline_palette.is_none());
}

fn matches_rgb(pixel: [u8; 4], expected: [u8; 3], tolerance: u8) -> bool {
    (0..3).all(|channel| pixel[channel].abs_diff(expected[channel]) <= tolerance)
}

fn count_matching_pixels(
    image: &CapturedImage,
    region: PixelRegion,
    expected: [u8; 3],
    tolerance: u8,
) -> u32 {
    let x_end = (region.x + region.width).min(image.width);
    let y_end = (region.y + region.height).min(image.height);
    let mut count = 0;
    for y in region.y..y_end {
        for x in region.x..x_end {
            if image
                .pixel(x, y)
                .is_some_and(|pixel| matches_rgb(pixel, expected, tolerance))
            {
                count += 1;
            }
        }
    }
    count
}

/// Contiguous runs of pixels matching `expected` on scanline `y`.
fn outline_runs_on_row(
    image: &CapturedImage,
    y: u32,
    expected: [u8; 3],
    tolerance: u8,
) -> Vec<(u32, u32)> {
    let mut runs = Vec::new();
    let mut start: Option<u32> = None;
    for x in 0..image.width {
        let matched = image
            .pixel(x, y)
            .is_some_and(|pixel| matches_rgb(pixel, expected, tolerance));
        match (matched, start) {
            (true, None) => start = Some(x),
            (false, Some(run_start)) => {
                runs.push((run_start, x - run_start));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(run_start) = start {
        runs.push((run_start, image.width - run_start));
    }
    runs
}

fn save_and_check(offscreen: &mut OffscreenApp, file_name: &str) -> CapturedImage {
    let (image, path) = offscreen
        .capture_and_save(file_name)
        .unwrap_or_else(|err| panic!("failed to capture/save {file_name}: {err}"));
    assert_eq!(path, offscreen_output_path(file_name));
    assert!(Path::new(&path).is_file(), "PNG artifact missing: {path:?}");
    let reloaded = load_png(&path).expect("saved outline PNG should reload");
    assert_eq!(
        (reloaded.width, reloaded.height),
        (image.width, image.height)
    );
    image
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_outline_width_stays_constant_between_near_and_far_cameras() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut offscreen = new_outline_styled_offscreen(320, 320);
    let zone_zero = linear_rgb_to_srgb_bytes(genshin_outline_color([1.0, 1.0, 1.0, 0.1]));
    let width_px = 4.0;
    {
        let world = offscreen.app.world_mut();
        let material = add_character_material(
            world,
            AnimePreset::GenshinClassic,
            AnimeMaterialKind::Body,
            [200, 255, 200, 255],
            [255, 255, 255, 26],
        );
        let mesh = add_sphere_mesh(world, 1.0, [1.0, 1.0, 1.0, 1.0]);
        world.spawn((
            Mesh3d(mesh),
            MeshMaterial3d(material),
            AnimeOutline,
            AnimeOutlineSettings {
                width: width_px,
                depth_min: 0.5,
                depth_max: 20.0,
                vertex_color_weight: AnimeOutlineWeightChannel::Auto,
                z_bias: 0.0005,
                ..AnimeOutlineSettings::default()
            },
            Visibility::Visible,
            NoFrustumCulling,
        ));
    }

    set_camera_distance(&mut offscreen.app, 3.0);
    let near = save_and_check(&mut offscreen, "outline_styled_near.png");
    set_camera_distance(&mut offscreen.app, 6.5);
    let far = save_and_check(&mut offscreen, "outline_styled_far.png");

    let center_y = 160;
    let near_runs = outline_runs_on_row(&near, center_y, zone_zero, 18);
    let far_runs = outline_runs_on_row(&far, center_y, zone_zero, 18);
    println!("[outline_styled] near outline runs={near_runs:?} far outline runs={far_runs:?}");
    assert!(
        near_runs.len() >= 2 && far_runs.len() >= 2,
        "near/far spheres must expose left and right outline runs: near={near_runs:?} far={far_runs:?}"
    );
    let near_thickness = (near_runs[0].1 + near_runs[near_runs.len() - 1].1) as f32 / 2.0;
    let far_thickness = (far_runs[0].1 + far_runs[far_runs.len() - 1].1) as f32 / 2.0;
    println!(
        "[outline_styled] near outline thickness={near_thickness}px far={far_thickness}px width={width_px}px"
    );
    assert!(
        (near_thickness - width_px).abs() <= 2.5,
        "near outline thickness {near_thickness}px should be close to width {width_px}px"
    );
    assert!(
        (far_thickness - width_px).abs() <= 2.5,
        "far outline thickness {far_thickness}px should be close to width {width_px}px"
    );
    assert!(
        (near_thickness - far_thickness).abs() <= 2.0,
        "constant-screen-width outline must keep similar pixel thickness near ({near_thickness}px) vs far ({far_thickness}px)"
    );

    assert_no_fatal_errors(&captured_errors);
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_zero_weight_and_standard_material_receive_no_outline() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut offscreen = new_outline_styled_offscreen(384, 256);
    let zone_zero = linear_rgb_to_srgb_bytes(genshin_outline_color([1.0, 1.0, 1.0, 0.1]));
    let settings = AnimeOutlineSettings {
        width: 4.0,
        ..AnimeOutlineSettings::default()
    };
    {
        let world = offscreen.app.world_mut();
        let weighted_material = add_character_material(
            world,
            AnimePreset::GenshinClassic,
            AnimeMaterialKind::Body,
            [200, 255, 200, 255],
            [255, 255, 255, 26],
        );
        let zero_material = add_character_material(
            world,
            AnimePreset::GenshinClassic,
            AnimeMaterialKind::Body,
            [200, 220, 255, 255],
            [255, 255, 255, 26],
        );
        // Genshin Auto resolves to vertex color alpha: 0.0 disables outline.
        spawn_outlined_sphere(
            world,
            Vec3::new(-1.4, 0.0, 0.0),
            0.45,
            [1.0, 1.0, 1.0, 1.0],
            weighted_material,
            settings.clone(),
        );
        spawn_outlined_sphere(
            world,
            Vec3::new(0.0, 0.0, 0.0),
            0.45,
            [1.0, 1.0, 1.0, 0.0],
            zero_material,
            settings.clone(),
        );
        // StandardMaterial + AnimeOutline marker must still be excluded.
        let standard_material =
            world
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial {
                    base_color: Color::srgb_u8(40, 220, 90),
                    unlit: true,
                    ..StandardMaterial::default()
                });
        let mesh = add_sphere_mesh(world, 0.45, [1.0, 1.0, 1.0, 1.0]);
        world.spawn((
            Mesh3d(mesh),
            MeshMaterial3d(standard_material),
            Transform::from_xyz(1.4, 0.0, 0.0),
            AnimeOutline,
            settings,
            Visibility::Visible,
            NoFrustumCulling,
        ));
    }

    let image = save_and_check(&mut offscreen, "outline_styled_zero_standard.png");
    // Sphere centers land at x = 192 + world_x * (128 / 2.071) ≈ [105, 192, 279].
    let weighted_region = PixelRegion::new(64, 80, 82, 96);
    let zero_region = PixelRegion::new(151, 80, 82, 96);
    let standard_region = PixelRegion::new(238, 80, 82, 96);
    let weighted_count = count_matching_pixels(&image, weighted_region, zone_zero, 18);
    let zero_count = count_matching_pixels(&image, zero_region, zone_zero, 18);
    let standard_count = count_matching_pixels(&image, standard_region, zone_zero, 18);
    println!(
        "[outline_styled] weighted outline={weighted_count} zero-weight={zero_count} standard={standard_count}"
    );
    assert!(
        weighted_count > 10,
        "weighted sphere must draw outline pixels, got {weighted_count}"
    );
    assert_eq!(
        zero_count, 0,
        "vertex-color weight 0.0 region must not draw outline pixels, got {zero_count}"
    );
    assert_eq!(
        standard_count, 0,
        "StandardMaterial mesh must not enter the outline phase, got {standard_count}"
    );
    let standard_center = image
        .pixel(279, 128)
        .expect("standard sphere center must be in bounds");
    assert!(
        standard_center[1] > 150 && standard_center[0] < 130,
        "StandardMaterial mesh must keep its own green color, pixel={standard_center:?}"
    );

    assert_no_fatal_errors(&captured_errors);
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_genshin_outline_matches_five_zone_palette() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut offscreen = new_outline_styled_offscreen(512, 256);
    let zone_bytes = [26u8, 77, 128, 179, 230];
    let x_positions = [-2.8_f32, -1.4, 0.0, 1.4, 2.8];
    let settings = AnimeOutlineSettings {
        width: 4.0,
        ..AnimeOutlineSettings::default()
    };
    {
        let world = offscreen.app.world_mut();
        for (position, zone_byte) in x_positions.into_iter().zip(zone_bytes) {
            let material = add_character_material(
                world,
                AnimePreset::GenshinClassic,
                AnimeMaterialKind::Body,
                [235, 235, 235, 255],
                [255, 255, 255, zone_byte],
            );
            spawn_outlined_sphere(
                world,
                Vec3::new(position, 0.0, 0.0),
                0.45,
                [1.0, 1.0, 1.0, 1.0],
                material,
                settings.clone(),
            );
        }
    }

    let image = save_and_check(&mut offscreen, "outline_styled_genshin_zones.png");
    let mut expected_colors = Vec::new();
    for (index, zone_byte) in zone_bytes.into_iter().enumerate() {
        let expected = linear_rgb_to_srgb_bytes(genshin_outline_color([
            1.0,
            1.0,
            1.0,
            f32::from(zone_byte) / 255.0,
        ]));
        expected_colors.push(expected);
        // x center = 256 + world_x * (256 / 4.142) ≈ [83, 170, 256, 343, 429].
        let center_x = (256.0 + x_positions[index] * (256.0 / 4.142)) as u32;
        let region = PixelRegion::new(center_x.saturating_sub(34), 90, 68, 76);
        let count = count_matching_pixels(&image, region, expected, 18);
        println!(
            "[outline_styled] genshin zone {index} expected={expected:?} matched_pixels={count}"
        );
        assert!(
            count > 8,
            "Genshin zone {index} outline color {expected:?} must appear around its sphere, got {count} pixels"
        );
    }
    for first in 0..expected_colors.len() {
        for second in first + 1..expected_colors.len() {
            assert_ne!(
                expected_colors[first], expected_colors[second],
                "each Genshin outline zone must use a distinct palette color"
            );
        }
    }

    assert_no_fatal_errors(&captured_errors);
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_genshin_outline_supports_per_material_palette_override() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut offscreen = new_outline_styled_offscreen(256, 256);
    let custom_linear = [0.75, 0.2, 0.35];
    let custom_palette = [custom_linear; 5];
    let settings = AnimeOutlineSettings {
        width: 4.0,
        ..AnimeOutlineSettings::default()
    };
    {
        let world = offscreen.app.world_mut();
        let material = add_character_material(
            world,
            AnimePreset::GenshinClassic,
            AnimeMaterialKind::Body,
            [235, 235, 235, 255],
            [255, 255, 255, 179], // zone 3
        );
        world
            .resource_mut::<Assets<AnimeCharacterMaterial>>()
            .get_mut(&material)
            .expect("material just inserted")
            .outline_palette = Some(custom_palette);
        spawn_outlined_sphere(
            world,
            Vec3::ZERO,
            0.6,
            [1.0, 1.0, 1.0, 1.0],
            material,
            settings,
        );
    }
    let image = save_and_check(&mut offscreen, "outline_styled_custom_palette.png");
    let expected = linear_rgb_to_srgb_bytes(custom_linear);
    let builtin_zone3 =
        linear_rgb_to_srgb_bytes(genshin_outline_color([1.0, 1.0, 1.0, 179.0 / 255.0]));
    let count = count_matching_pixels(&image, PixelRegion::full(256, 256), expected, 18);
    let builtin_count =
        count_matching_pixels(&image, PixelRegion::full(256, 256), builtin_zone3, 12);
    println!(
        "[outline_styled] custom palette expected={expected:?} matched={count} builtin_zone3={builtin_zone3:?} builtin_count={builtin_count}"
    );
    assert!(
        count > 8,
        "per-material outline palette override must draw pixels, got {count}"
    );
    assert_eq!(
        builtin_count, 0,
        "built-in zone-3 palette color must be replaced by the override"
    );
    assert_no_fatal_errors(&captured_errors);
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_zzz_outline_matches_dynamic_hsv_darkening() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut offscreen = new_outline_styled_offscreen(384, 256);
    let base_srgb = [204u8, 128, 77, 255];
    let base_linear = [
        srgb_byte_to_linear(base_srgb[0]),
        srgb_byte_to_linear(base_srgb[1]),
        srgb_byte_to_linear(base_srgb[2]),
    ];
    let settings = AnimeOutlineSettings {
        width: 4.0,
        ..AnimeOutlineSettings::default()
    };
    {
        let world = offscreen.app.world_mut();
        let nonmetal = add_character_material(
            world,
            AnimePreset::ZzzHybridPbr,
            AnimeMaterialKind::Body,
            base_srgb,
            [255, 0, 255, 255],
        );
        let metal = add_character_material(
            world,
            AnimePreset::ZzzHybridPbr,
            AnimeMaterialKind::Metal,
            base_srgb,
            [255, 255, 255, 255],
        );
        spawn_outlined_sphere(
            world,
            Vec3::new(-1.0, 0.0, 0.0),
            0.6,
            [1.0, 1.0, 1.0, 1.0],
            nonmetal,
            settings.clone(),
        );
        spawn_outlined_sphere(
            world,
            Vec3::new(1.0, 0.0, 0.0),
            0.6,
            [1.0, 1.0, 1.0, 1.0],
            metal,
            settings,
        );
        // Light comes from +X so the right silhouette is lit (NoL ≈ +1) and
        // the left silhouette is backlit (NoL ≈ -1).
        world.spawn((
            DirectionalLight {
                illuminance: 10_000.0,
                ..DirectionalLight::default()
            },
            Transform::from_xyz(5.0, 0.0, 0.0).looking_at(Vec3::ZERO, Vec3::Y),
        ));
    }

    let image = save_and_check(&mut offscreen, "outline_styled_zzz_hsv.png");
    let y = 128;

    let check_sphere = |expected_left: [u8; 3],
                        expected_right: [u8; 3],
                        center_x: u32,
                        label: &str|
     -> ([u8; 4], [u8; 4]) {
        let region = PixelRegion::new(center_x.saturating_sub(80), 40, 160, 176);
        let mut left = None;
        let mut right = None;
        for x in region.x..(region.x + region.width).min(image.width) {
            let pixel = image.pixel(x, y).expect("pixel in bounds");
            if left.is_none() && matches_rgb(pixel, expected_left, 26) {
                left = Some(pixel);
            }
            if matches_rgb(pixel, expected_right, 26) {
                right = Some(pixel);
            }
        }
        let left = left.unwrap_or_else(|| panic!("{label}: no backlit outline pixel found"));
        let right = right.unwrap_or_else(|| panic!("{label}: no lit outline pixel found"));
        println!(
            "[outline_styled] {label} left(backlit)={left:?} expected={expected_left:?} right(lit)={right:?} expected={expected_right:?}"
        );
        (left, right)
    };

    // Non-metal sphere at x ≈ 192 - 61.8 ≈ 130; metal at x ≈ 254.
    let nonmetal_left = linear_rgb_to_srgb_bytes(zzz_outline_color(base_linear, 0.0, -1.0));
    let nonmetal_right = linear_rgb_to_srgb_bytes(zzz_outline_color(base_linear, 0.0, 1.0));
    let metal_left = linear_rgb_to_srgb_bytes(zzz_outline_color(base_linear, 1.0, -1.0));
    let metal_right = linear_rgb_to_srgb_bytes(zzz_outline_color(base_linear, 1.0, 1.0));
    let (nonmetal_left_px, nonmetal_right_px) =
        check_sphere(nonmetal_left, nonmetal_right, 130, "nonmetal");
    let (metal_left_px, metal_right_px) = check_sphere(metal_left, metal_right, 254, "metal");

    // Lit silhouette must be brighter than backlit for both metal states.
    assert!(
        u32::from(nonmetal_right_px[0]) + u32::from(nonmetal_right_px[1])
            > u32::from(nonmetal_left_px[0]) + u32::from(nonmetal_left_px[1]),
        "ZZZ non-metal lit outline must be brighter than backlit outline"
    );
    assert!(
        u32::from(metal_right_px[0]) + u32::from(metal_right_px[1])
            > u32::from(metal_left_px[0]) + u32::from(metal_left_px[1]),
        "ZZZ metal lit outline must be brighter than backlit outline"
    );
    // Metallic outline must be darker than non-metal at the same lighting.
    assert!(
        u32::from(metal_right_px[1]) < u32::from(nonmetal_right_px[1]),
        "ZZZ metallic lit outline value must be darker than non-metal"
    );

    assert_no_fatal_errors(&captured_errors);
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_zzz_outline_supports_with_outline_color_override() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut offscreen = new_outline_styled_offscreen(256, 256);
    let custom_linear = [0.75_f32, 0.2, 0.35];
    // Keep `offscreen` mutable for `save_and_check`.
    let settings = AnimeOutlineSettings {
        width: 4.0,
        ..AnimeOutlineSettings::default()
    };
    {
        let world = offscreen.app.world_mut();
        let material = add_character_material(
            world,
            AnimePreset::ZzzHybridPbr,
            AnimeMaterialKind::Body,
            [204, 128, 77, 255],
            [255, 0, 255, 255],
        );
        let material = world
            .resource_mut::<Assets<AnimeCharacterMaterial>>()
            .get_mut(&material)
            .expect("material just inserted")
            .clone()
            .with_outline_color(custom_linear);
        let material = world
            .resource_mut::<Assets<AnimeCharacterMaterial>>()
            .add(material);
        spawn_outlined_sphere(
            world,
            Vec3::ZERO,
            0.6,
            [1.0, 1.0, 1.0, 1.0],
            material,
            settings,
        );
        world.spawn((
            DirectionalLight {
                illuminance: 10_000.0,
                ..DirectionalLight::default()
            },
            Transform::from_xyz(5.0, 0.0, 0.0).looking_at(Vec3::ZERO, Vec3::Y),
        ));
    }
    let image = save_and_check(&mut offscreen, "outline_styled_zzz_fixed_color.png");
    let expected = linear_rgb_to_srgb_bytes(custom_linear);
    let dynamic_lit = linear_rgb_to_srgb_bytes(zzz_outline_color(
        [
            srgb_byte_to_linear(204),
            srgb_byte_to_linear(128),
            srgb_byte_to_linear(77),
        ],
        0.0,
        1.0,
    ));
    let fixed_count = count_matching_pixels(&image, PixelRegion::full(256, 256), expected, 18);
    let dynamic_count = count_matching_pixels(&image, PixelRegion::full(256, 256), dynamic_lit, 12);
    println!(
        "[outline_styled] zzz fixed outline expected={expected:?} matched={fixed_count} dynamic={dynamic_lit:?} dynamic_count={dynamic_count}"
    );
    assert!(
        fixed_count > 8,
        "ZZZ with_outline_color must draw exact fixed outline pixels, got {fixed_count}"
    );
    assert_eq!(
        dynamic_count, 0,
        "ZZZ fixed outline override must not output dynamic HSV color {dynamic_lit:?}"
    );
    assert_no_fatal_errors(&captured_errors);
}

/// UV sphere with only `POSITION` + `NORMAL` (24-byte interleaved stride) and
/// no `_SMOOTH_NORMAL`, mirroring a glTF mesh rendered before the runtime
/// outline fallback grows its stride to 40 bytes.
fn sphere_mesh_position_normal(radius: f32, segments: u32, rings: u32) -> Mesh {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    for ring in 0..=rings {
        let v = ring as f32 / rings as f32;
        let phi = std::f32::consts::PI * v;
        let sin_phi = phi.sin();
        let cos_phi = phi.cos();
        for segment in 0..=segments {
            let u = segment as f32 / segments as f32;
            let theta = std::f32::consts::TAU * u;
            let normal = [sin_phi * theta.cos(), cos_phi, sin_phi * theta.sin()];
            positions.push([normal[0] * radius, normal[1] * radius, normal[2] * radius]);
            normals.push(normal);
        }
    }

    let stride = segments + 1;
    for ring in 0..rings {
        for segment in 0..segments {
            let a = ring * stride + segment;
            let b = (ring + 1) * stride + segment;
            let c = ring * stride + segment + 1;
            let d = (ring + 1) * stride + segment + 1;
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

fn mesh_layout_info(world: &World, mesh_asset_id: AssetId<Mesh>) -> (u64, bool) {
    let meshes = world
        .resource::<Assets<Mesh>>()
        .get(mesh_asset_id)
        .expect("test mesh asset missing");
    let mut layouts = MeshVertexBufferLayouts::default();
    let layout = meshes.get_mesh_vertex_buffer_layout(&mut layouts);
    (
        layout.0.layout().array_stride,
        layout.0.contains(smooth_normal_attribute()),
    )
}

#[derive(Resource)]
struct PendingRuntimeOutlineMount {
    entity: Entity,
    settings: AnimeOutlineSettings,
    mounted: bool,
}

/// Runs in `PostUpdate`, after `ensure_outline_smooth_normals` has already
/// executed for the frame. The extract schedule therefore queues the marker
/// with the old 24-byte layout first; on the next frame `Update` mutates the
/// mesh to 40 bytes and the queue must notice the layout change.
fn mount_outline_in_post_update(
    mut commands: Commands,
    mut pending: ResMut<PendingRuntimeOutlineMount>,
) {
    if pending.mounted {
        return;
    }
    commands
        .entity(pending.entity)
        .insert((AnimeOutline, pending.settings.clone()));
    pending.mounted = true;
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_runtime_outline_mount_after_frame_requeues_changed_vertex_layout() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut offscreen = new_outline_styled_offscreen(256, 256);
    let zone_zero = linear_rgb_to_srgb_bytes(genshin_outline_color([1.0, 1.0, 1.0, 0.1]));
    let settings = AnimeOutlineSettings {
        width: 4.0,
        ..AnimeOutlineSettings::default()
    };

    let (entity, mesh_asset_id) = {
        let world = offscreen.app.world_mut();
        let material = add_character_material(
            world,
            AnimePreset::GenshinClassic,
            AnimeMaterialKind::Body,
            [235, 235, 235, 255],
            [255, 255, 255, 26],
        );
        let mesh_handle = world
            .resource_mut::<Assets<Mesh>>()
            .add(sphere_mesh_position_normal(0.6, 24, 16));
        let mesh_asset_id = mesh_handle.id();
        let entity = world
            .spawn((
                Mesh3d(mesh_handle),
                MeshMaterial3d(material),
                Visibility::Visible,
                NoFrustumCulling,
            ))
            .id();
        (entity, mesh_asset_id)
    };

    // Render several frames WITHOUT `AnimeOutline` while the mesh uses the
    // original 24-byte stride and has no `_SMOOTH_NORMAL`.
    offscreen.render_frames(3);
    assert_eq!(
        mesh_layout_info(offscreen.app.world(), mesh_asset_id),
        (24, false),
        "baseline mesh must have no _SMOOTH_NORMAL and a 24-byte stride"
    );

    offscreen.app.insert_resource(PendingRuntimeOutlineMount {
        entity,
        settings,
        mounted: false,
    });
    offscreen
        .app
        .add_systems(PostUpdate, mount_outline_in_post_update);

    // Frame N: PostUpdate mounts `AnimeOutline` after Update ran, so the
    // outline queue first specializes for the old layout.
    offscreen.render_frames(1);
    assert_eq!(
        mesh_layout_info(offscreen.app.world(), mesh_asset_id),
        (24, false),
        "frame N must extract the outline marker before runtime smooth-normal generation"
    );

    // Frame N+1: Update generates `_SMOOTH_NORMAL` (stride 24 -> 40) and the
    // cached outline queue must re-specialize/rebind immediately.
    offscreen.render_frames(1);
    assert_eq!(
        mesh_layout_info(offscreen.app.world(), mesh_asset_id),
        (40, true),
        "runtime fallback must insert _SMOOTH_NORMAL and grow the stride to 40 bytes"
    );

    let image = save_and_check(&mut offscreen, "outline_styled_runtime_layout.png");
    let full = PixelRegion::full(image.width, image.height);
    let outline_pixels = count_matching_pixels(&image, full, zone_zero, 18);
    println!(
        "[outline_styled] runtime layout outline pixels={outline_pixels} expected={zone_zero:?}"
    );
    assert!(
        outline_pixels > 80,
        "outline re-specialized after _SMOOTH_NORMAL insertion must still draw normal outline pixels, got {outline_pixels}"
    );
    assert!(
        outline_pixels < 12_000,
        "outline must stay a thin silhouette ring, got {outline_pixels} matching pixels (possible full-screen spikes)"
    );

    // The outline shell must produce left/right outline runs on the center row,
    // not full-screen shards.
    let runs = outline_runs_on_row(&image, 128, zone_zero, 18);
    println!("[outline_styled] runtime layout center row runs={runs:?}");
    assert!(
        runs.len() >= 2,
        "runtime-mounted outline should expose left/right silhouette runs, got {runs:?}"
    );

    // Screen borders must remain clean background (no full-screen spikes or
    // abnormal brown/filled regions).
    let border = 8u32;
    let mut border_outline = 0u32;
    let mut border_background = 0u32;
    let mut border_total = 0u32;
    for y in 0..image.height {
        for x in 0..image.width {
            if x < border || y < border || x >= image.width - border || y >= image.height - border {
                border_total += 1;
                let pixel = image.pixel(x, y).expect("border pixel in bounds");
                if matches_rgb(pixel, zone_zero, 18) {
                    border_outline += 1;
                }
                if matches_rgb(pixel, BACKGROUND_RGB, 12) {
                    border_background += 1;
                }
            }
        }
    }
    println!(
        "[outline_styled] runtime layout border total={border_total} background={border_background} outline={border_outline}"
    );
    assert_eq!(
        border_outline, 0,
        "outline pixels must not spike across the screen border, got {border_outline}"
    );
    assert!(
        border_background * 100 >= border_total * 90,
        "screen borders must stay background after runtime layout change, got {border_background}/{border_total} background pixels"
    );

    // The sphere center should render the character material, not outline
    // debris or a full-screen abnormal color.
    let center = image.pixel(128, 128).expect("center pixel in bounds");
    println!("[outline_styled] runtime layout center pixel={center:?}");
    assert!(
        !matches_rgb(center, zone_zero, 18),
        "sphere center must keep material shading instead of outline color: {center:?}"
    );

    assert_no_fatal_errors(&captured_errors);
}
