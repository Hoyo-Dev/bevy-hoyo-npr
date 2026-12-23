//! `FACE-02` screen-space bang shadow mask + optional proxy shadow verification.
//!
//! CPU tests cover the view-space light offset formula, reverse-Z depth
//! comparison, quality-grade gating (`PcHigh` / `MobileMedium` / `WebLow`),
//! mask target rebuild rules, and `MinimalPlugins` plugin registration. The
//! ignored GPU test mounts [`HairShadowPlugin`] offscreen and verifies:
//! - face pixels covered by the offset bang mask darken while untouched face
//!   regions, hair, eyes and background keep their baseline color;
//! - moving the main light direction moves the shadow position;
//! - the `AnimeHairShadowProxy` mode multiplies face color on its own;
//! - disabling the switch is pixel-identical to a scene without hair markers;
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
    mesh::{Indices, Mesh, Mesh3d, MeshPlugin, PrimitiveTopology},
    pbr::{MeshMaterial3d, PbrPlugin},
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
    ANIME_HAIR_MASK_SHADER_PATH, ANIME_HAIR_SHADOW_PROXY_SHADER_PATH, AnimeCameraPreset,
    AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeHairPart, AnimeHairShadowProxy,
    AnimeMaterialConfig, AnimeMaterialKind, AnimePreset, AnimeQualityPreset, HAIR_MASK_FORMAT,
    HAIR_SHADOW_DEPTH_BIAS, HAIR_SHADOW_PROXY_COLOR, HairMaskPhase, HairShadowPlan,
    HairShadowPlugin, hair_mask_target_requires_rebuild, hair_shadow_depth_occludes,
    hair_shadow_factor, hair_shadow_offset_pixels, hair_shadow_pixel_scale, hair_shadow_plan,
    hair_shadow_sample_pixel, hair_shadow_sample_uv, hair_shadow_screen_direction,
    quality_supports_hair_shadow_proxy,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion, load_png,
    offscreen_output_path,
};

const BACKGROUND_RGB: [u8; 3] = [16, 32, 72];

// ---------------------------------------------------------------------------
// CPU unit tests
// ---------------------------------------------------------------------------

#[test]
fn hair_shadow_offset_formula_projects_view_space_light_and_clamps() {
    // View-space +Y (up) maps to -Y in screen pixel space.
    let dir = hair_shadow_screen_direction([3.0, 4.0, -1.0]);
    assert!((dir[0] - 0.6).abs() < 1e-5);
    assert!((dir[1] + 0.8).abs() < 1e-5);
    assert_eq!(hair_shadow_screen_direction([0.0, 0.0, -1.0]), [0.0, 1.0]);
    assert_eq!(
        hair_shadow_screen_direction([f32::NAN, 0.0, 1.0]),
        [0.0, 1.0]
    );

    // Depth scale clamps and non-finite input falls back to the reference.
    assert!((hair_shadow_pixel_scale(5.0) - 1.0).abs() < 1e-6);
    assert_eq!(hair_shadow_pixel_scale(0.01), 0.5);
    assert_eq!(hair_shadow_pixel_scale(1000.0), 2.0);
    assert_eq!(hair_shadow_pixel_scale(f32::NAN), 1.0);

    // Offset pixels follow the light direction and scale with depth.
    let offset = hair_shadow_offset_pixels(5.0, [3.0, 4.0, 0.0]);
    assert!((offset[0] - 0.6 * 16.0).abs() < 1e-4);
    assert!((offset[1] + 0.8 * 16.0).abs() < 1e-4);
    let near = hair_shadow_offset_pixels(1.0, [0.0, 1.0, 0.0]);
    let far = hair_shadow_offset_pixels(20.0, [0.0, 1.0, 0.0]);
    assert!(near[1] < 0.0 && far[1] < near[1]);

    // Light from the opposite side flips the horizontal offset direction.
    let left = hair_shadow_offset_pixels(5.0, [-1.0, 1.0, 0.0]);
    assert!(left[0] < 0.0 && left[1] < 0.0);

    // Sample coordinates clamp to viewport bounds and convert to UV.
    let clamped = hair_shadow_sample_pixel([2.0, 250.0], [256.0, 256.0], [-10.0, 20.0]);
    assert_eq!(clamped, [0.0, 255.0]);
    let uv = hair_shadow_sample_uv([128.0, 128.0], [256.0, 256.0], [0.0, 0.0]);
    assert!((uv[0] - 0.5).abs() < 1e-6 && (uv[1] - 0.5).abs() < 1e-6);
}

#[test]
fn hair_shadow_uses_reverse_z_depth_comparison() {
    // Reverse-Z: closer surfaces have greater depth values.
    assert!(hair_shadow_depth_occludes(0.80, 0.90));
    assert!(!hair_shadow_depth_occludes(0.90, 0.80));
    assert!(!hair_shadow_depth_occludes(0.90, 0.90));
    assert!(!hair_shadow_depth_occludes(
        0.90,
        0.90 + HAIR_SHADOW_DEPTH_BIAS * 0.5
    ));
    assert!(!hair_shadow_depth_occludes(f32::NAN, 0.9));

    // Coverage below threshold or a farther sample never darkens.
    assert_eq!(hair_shadow_factor(0.1, 0.8, 0.9), 0.0);
    assert_eq!(hair_shadow_factor(1.0, 0.9, 0.8), 0.0);
    let partial = hair_shadow_factor(0.5, 0.8, 0.9);
    let full = hair_shadow_factor(1.0, 0.8, 0.9);
    assert!(partial > 0.0 && partial < full);
    assert!((full - 0.65).abs() < 1e-6);
    // Non-finite / cleared depth is rejected.
    assert_eq!(hair_shadow_factor(1.0, 0.8, f32::NAN), 0.0);
    assert_eq!(hair_shadow_factor(1.0, 0.8, 0.0), 0.0);

    // Hair behind the face (hair depth smaller than face depth in reverse-Z)
    // must never occlude: the mask pass depth-tests against the prepass depth
    // and hidden back hair produces no mask coverage.
    assert!(
        !hair_shadow_depth_occludes(0.82, 0.70),
        "hidden hair behind the face must not pass the reverse-Z occlusion test"
    );
    assert_eq!(
        hair_shadow_factor(1.0, 0.82, 0.70),
        0.0,
        "hidden back hair must contribute zero screen-space shadow"
    );
}

#[test]
fn hair_shadow_quality_gating_matrix() {
    let high = hair_shadow_plan(AnimeQualityPreset::PcHigh, true);
    assert!(high.screen_space_hair_shadow);
    assert!(high.proxy_hair_shadow);

    let medium = hair_shadow_plan(AnimeQualityPreset::MobileMedium, true);
    assert!(!medium.screen_space_hair_shadow);
    assert!(medium.proxy_hair_shadow);

    let low = hair_shadow_plan(AnimeQualityPreset::WebLow, true);
    assert!(!low.screen_space_hair_shadow);
    assert!(!low.proxy_hair_shadow);

    // Camera preset switch can only disable, never enable beyond quality.
    for quality in [
        AnimeQualityPreset::PcHigh,
        AnimeQualityPreset::MobileMedium,
        AnimeQualityPreset::WebLow,
    ] {
        assert_eq!(hair_shadow_plan(quality, false), HairShadowPlan::default());
    }
    assert!(!quality_supports_hair_shadow_proxy(
        AnimeQualityPreset::WebLow
    ));
    assert!(quality_supports_hair_shadow_proxy(
        AnimeQualityPreset::MobileMedium
    ));
}

#[test]
fn hair_mask_target_rebuild_and_constants() {
    assert_eq!(HAIR_MASK_FORMAT, TextureFormat::R8Unorm);
    assert_eq!(
        ANIME_HAIR_MASK_SHADER_PATH,
        "embedded://bevy_hoyo_npr/shaders/hair_mask.wesl"
    );
    assert_eq!(
        ANIME_HAIR_SHADOW_PROXY_SHADER_PATH,
        "embedded://bevy_hoyo_npr/shaders/hair_shadow_proxy.wesl"
    );
    assert!((HAIR_SHADOW_PROXY_COLOR[0] - 0.52).abs() < 1e-6);

    let size_a = UVec2::new(256, 256);
    let size_b = UVec2::new(512, 256);
    assert!(hair_mask_target_requires_rebuild(None, size_a, true));
    assert!(!hair_mask_target_requires_rebuild(
        Some(size_a),
        size_a,
        true
    ));
    assert!(hair_mask_target_requires_rebuild(
        Some(size_a),
        size_b,
        true
    ));
    assert!(!hair_mask_target_requires_rebuild(None, size_a, false));
    assert!(!hair_mask_target_requires_rebuild(
        Some(size_a),
        size_b,
        false
    ));

    // Shader source wires the HAIR_SHADOW_ENABLED branch without touching
    // the six-slot material texture binding layout.
    let material_source = include_str!("../src/shaders/anime_material.wesl");
    assert!(material_source.contains("HAIR_SHADOW_ENABLED"));
    assert!(material_source.contains("anime_hair_shadow_mask"));
    assert!(material_source.contains("view_transmission_texture"));
    assert!(material_source.contains("HAIR_SHADOW_TINT"));
}

#[test]
fn hair_shadow_plugin_builds_with_minimal_plugins() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, HairShadowPlugin));
    app.update();

    let hair = AnimeHairPart;
    assert_eq!(format!("{hair:?}"), "AnimeHairPart");
    let proxy = AnimeHairShadowProxy;
    assert_eq!(format!("{proxy:?}"), "AnimeHairShadowProxy");

    // The phase type is exported and distinct from other custom phases.
    let _ = std::any::type_name::<HairMaskPhase>();
}

// ---------------------------------------------------------------------------
// GPU offscreen test
// ---------------------------------------------------------------------------

fn new_hair_offscreen(
    config: OffscreenConfig,
    quality: AnimeQualityPreset,
    camera_hair_shadow: bool,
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
    // `HairShadowPlugin` exactly once by default.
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
        enable_hair_shadow: camera_hair_shadow,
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

fn tilted_quad_mesh(half_width: f32, half_height: f32, slope_z_per_x: f32) -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![
            [-half_width, -half_height, -half_width * slope_z_per_x],
            [half_width, -half_height, half_width * slope_z_per_x],
            [half_width, half_height, half_width * slope_z_per_x],
            [-half_width, half_height, -half_width * slope_z_per_x],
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

struct HairSceneParams {
    global_hair_shadow: bool,
    camera_hair_shadow: bool,
    quality: AnimeQualityPreset,
    hair_marker: bool,
    proxy_quad: bool,
    /// Place the marked hair quad behind the face (z = -0.35) instead of in
    /// front (z = +0.35) to verify depth-tested mask rejection.
    hair_behind: bool,
    /// Tilt the face quad in depth (z = 0.25 * x) so an offset sample point
    /// changes prepass depth and would trip a non-depth-masked false shadow.
    tilted_face: bool,
    light_dir: Vec3,
    file_name: &'static str,
}

fn render_hair_scene(params: &HairSceneParams) -> CapturedImage {
    bevy_hoyo_npr::set_global_render_features(bevy_hoyo_npr::AnimeRenderFeatures {
        depth_edge_light: false,
        hair_shadow: params.global_hair_shadow,
    });

    let mut offscreen = new_hair_offscreen(
        OffscreenConfig {
            width: 256,
            height: 256,
            clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
            camera_distance: 3.0,
            ..OffscreenConfig::default()
        },
        params.quality,
        params.camera_hair_shadow,
    );

    let make_material = |world: &mut World, rgb: [u8; 4], kind: AnimeMaterialKind| {
        let mut images = world.resource_mut::<Assets<Image>>();
        let base_color = images.add(solid_image(rgb, TextureFormat::Rgba8UnormSrgb));
        let ramp_lut = images.add(solid_image([255, 255, 255, 255], TextureFormat::Rgba8Unorm));
        // ILM.B = 0 disables the hard specular lobe; ILM.A = 0 selects zone 0.
        let packed_map_a = images.add(solid_image([255, 255, 0, 0], TextureFormat::Rgba8Unorm));
        let packed_map_b = images.add(solid_image([128, 128, 128, 255], TextureFormat::Rgba8Unorm));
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
    };

    let (face_mesh, hair_mesh, eye_mesh, proxy_mesh) = {
        let mut meshes = offscreen.app.world_mut().resource_mut::<Assets<Mesh>>();
        let face = if params.tilted_face {
            // Right side is closer to the camera, so sampling toward +X
            // increases reverse-Z depth even on the face itself.
            tilted_quad_mesh(0.8, 0.9, 0.5)
        } else {
            quad_mesh(0.8, 0.9)
        };
        (
            meshes.add(face),
            meshes.add(quad_mesh(0.45, 0.28)),
            meshes.add(quad_mesh(0.15, 0.06)),
            meshes.add(quad_mesh(0.5, 0.35)),
        )
    };
    let (face_material, hair_material, eye_material) = {
        let world = offscreen.app.world_mut();
        (
            make_material(world, [214, 176, 166, 255], AnimeMaterialKind::Face),
            make_material(world, [196, 48, 56, 255], AnimeMaterialKind::Hair),
            make_material(world, [48, 190, 72, 255], AnimeMaterialKind::Body),
        )
    };

    {
        let world = offscreen.app.world_mut();
        world.spawn((
            Mesh3d(face_mesh),
            MeshMaterial3d(face_material),
            Name::new("Face"),
        ));
        let hair_z = if params.hair_behind { -0.35 } else { 0.35 };
        let mut hair_entity = world.spawn((
            Mesh3d(hair_mesh),
            MeshMaterial3d(hair_material),
            Transform::from_xyz(0.0, 0.32, hair_z),
            Name::new("Bangs"),
        ));
        if params.hair_marker {
            hair_entity.insert(AnimeHairPart);
        }
        world.spawn((
            Mesh3d(eye_mesh),
            MeshMaterial3d(eye_material),
            Transform::from_xyz(0.0, -0.03, 0.08),
            Name::new("Eye"),
        ));
        if params.proxy_quad {
            world.spawn((
                Mesh3d(proxy_mesh),
                AnimeHairShadowProxy,
                Transform::from_xyz(0.0, 0.0, 0.25),
                Name::new("HairShadowProxy"),
            ));
        }
        let light_dir = params.light_dir.normalize();
        world.spawn((
            DirectionalLight {
                illuminance: 10_000.0,
                shadow_maps_enabled: false,
                ..default()
            },
            Transform::from_translation(light_dir * 10.0).looking_at(Vec3::ZERO, Vec3::Y),
        ));
    }

    let image = offscreen
        .capture()
        .unwrap_or_else(|err| panic!("hair shadow capture failed: {err}"));
    let output = offscreen_output_path(params.file_name);
    image
        .save_png(&output)
        .unwrap_or_else(|err| panic!("failed to save {}: {err}", output.display()));
    image
}

fn luminance(pixel: [u8; 4]) -> f32 {
    0.2126 * f32::from(pixel[0]) + 0.7152 * f32::from(pixel[1]) + 0.0722 * f32::from(pixel[2])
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

/// Returns (darkened pixel count, centroid x, max luminance delta) comparing
/// `enabled` against `baseline`.
fn darkened_stats(baseline: &CapturedImage, enabled: &CapturedImage) -> (u32, f32, f32) {
    let mut count = 0u32;
    let mut weighted_x = 0.0f32;
    let mut weight_sum = 0.0f32;
    let mut max_delta = 0.0f32;
    for y in 0..baseline.height {
        for x in 0..baseline.width {
            let pb = baseline.pixel(x, y).expect("pixel in bounds");
            let pe = enabled.pixel(x, y).expect("pixel in bounds");
            let delta = luminance(pb) - luminance(pe);
            if delta > 12.0 {
                count += 1;
                weighted_x += delta * x as f32;
                weight_sum += delta;
                max_delta = max_delta.max(delta);
            }
        }
    }
    let centroid_x = if weight_sum > 0.0 {
        weighted_x / weight_sum
    } else {
        0.0
    };
    (count, centroid_x, max_delta)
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
fn offscreen_hair_shadow_screen_space_proxy_and_disable() {
    let capture = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(capture.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let light_right = Vec3::new(0.35, 0.5, 1.0);
    let light_left = Vec3::new(-0.35, 0.5, 1.0);

    // 1. Enabled vs disabled baseline under the same light.
    let base_right = render_hair_scene(&HairSceneParams {
        global_hair_shadow: false,
        camera_hair_shadow: false,
        quality: AnimeQualityPreset::PcHigh,
        hair_marker: true,
        proxy_quad: false,
        hair_behind: false,
        tilted_face: false,
        light_dir: light_right,
        file_name: "hair_shadow_base_right.png",
    });
    let on_right = render_hair_scene(&HairSceneParams {
        global_hair_shadow: true,
        camera_hair_shadow: true,
        quality: AnimeQualityPreset::PcHigh,
        hair_marker: true,
        proxy_quad: false,
        hair_behind: false,
        tilted_face: false,
        light_dir: light_right,
        file_name: "hair_shadow_on_right.png",
    });
    let (count_right, centroid_right, max_delta_right) = darkened_stats(&base_right, &on_right);
    println!(
        "[hair_shadow] screen-space right count={count_right} centroid_x={centroid_right:.2} max_delta={max_delta_right:.2}"
    );
    assert!(
        count_right > 150,
        "offset bang mask must darken face pixels below the bangs, got {count_right}"
    );
    assert!(
        max_delta_right > 20.0,
        "hair shadow must noticeably darken the face (max luminance delta {max_delta_right:.2})"
    );

    // Far face region below the offset band stays unchanged.
    let far_face = PixelRegion::new(108, 195, 40, 18);
    let far_delta = max_channel_delta_in_region(&base_right, &on_right, far_face);
    assert!(
        far_delta <= 2.0,
        "face region away from the bangs must stay unchanged, got delta {far_delta:.2}"
    );

    // Eye (non-face material kind) inside the band is never tinted.
    let eye_region = PixelRegion::new(116, 130, 24, 12);
    let eye_delta = max_channel_delta_in_region(&base_right, &on_right, eye_region);
    assert!(
        eye_delta <= 2.0,
        "eye region must not be tinted by the hair shadow, got delta {eye_delta:.2}"
    );

    // Hair itself and background remain untouched.
    let hair_region = PixelRegion::new(96, 72, 40, 30);
    let hair_delta = max_channel_delta_in_region(&base_right, &on_right, hair_region);
    assert!(
        hair_delta <= 2.0,
        "hair region must not be darkened by its own shadow mask, got delta {hair_delta:.2}"
    );
    let background = PixelRegion::new(4, 4, 24, 24);
    let background_delta = max_channel_delta_in_region(&base_right, &on_right, background);
    assert!(
        background_delta <= 2.0,
        "background must stay unchanged, got delta {background_delta:.2}"
    );

    // 2. Moving the main light moves the shadow position.
    let base_left = render_hair_scene(&HairSceneParams {
        global_hair_shadow: false,
        camera_hair_shadow: false,
        quality: AnimeQualityPreset::PcHigh,
        hair_marker: true,
        proxy_quad: false,
        hair_behind: false,
        tilted_face: false,
        light_dir: light_left,
        file_name: "hair_shadow_base_left.png",
    });
    let on_left = render_hair_scene(&HairSceneParams {
        global_hair_shadow: true,
        camera_hair_shadow: true,
        quality: AnimeQualityPreset::PcHigh,
        hair_marker: true,
        proxy_quad: false,
        hair_behind: false,
        tilted_face: false,
        light_dir: light_left,
        file_name: "hair_shadow_on_left.png",
    });
    let (count_left, centroid_left, _) = darkened_stats(&base_left, &on_left);
    println!("[hair_shadow] screen-space left count={count_left} centroid_x={centroid_left:.2}");
    assert!(
        count_left > 150,
        "moved light must still cast a visible bang shadow, got {count_left}"
    );
    assert!(
        (centroid_right - centroid_left).abs() > 5.0,
        "moving the light direction must move the shadow centroid (right {centroid_right:.2}, left {centroid_left:.2})"
    );

    // 3. Proxy mesh mode (MobileMedium): multiply-blends the proxy region only.
    let proxy_off = render_hair_scene(&HairSceneParams {
        global_hair_shadow: false,
        camera_hair_shadow: true,
        quality: AnimeQualityPreset::MobileMedium,
        hair_marker: false,
        proxy_quad: false,
        hair_behind: false,
        tilted_face: false,
        light_dir: light_right,
        file_name: "hair_shadow_proxy_off.png",
    });
    let proxy_on = render_hair_scene(&HairSceneParams {
        global_hair_shadow: false,
        camera_hair_shadow: true,
        quality: AnimeQualityPreset::MobileMedium,
        hair_marker: false,
        proxy_quad: true,
        hair_behind: false,
        tilted_face: false,
        light_dir: light_right,
        file_name: "hair_shadow_proxy_on.png",
    });
    let proxy_inside = PixelRegion::new(100, 112, 56, 34);
    let proxy_delta = max_channel_delta_in_region(&proxy_off, &proxy_on, proxy_inside);
    let proxy_outside = PixelRegion::new(188, 120, 12, 20);
    let proxy_outside_delta = max_channel_delta_in_region(&proxy_off, &proxy_on, proxy_outside);
    println!(
        "[hair_shadow] proxy inside_delta={proxy_delta:.2} outside_delta={proxy_outside_delta:.2}"
    );
    assert!(
        proxy_delta > 40.0,
        "AnimeHairShadowProxy multiply blend must darken the covered face region, got delta {proxy_delta:.2}"
    );
    assert!(
        proxy_outside_delta <= 2.0,
        "face outside the proxy mesh must stay unchanged, got delta {proxy_outside_delta:.2}"
    );

    // WebLow disables the proxy pass completely.
    let low_off = render_hair_scene(&HairSceneParams {
        global_hair_shadow: false,
        camera_hair_shadow: true,
        quality: AnimeQualityPreset::WebLow,
        hair_marker: false,
        proxy_quad: false,
        hair_behind: false,
        tilted_face: false,
        light_dir: light_right,
        file_name: "hair_shadow_weblow_off.png",
    });
    let low_on = render_hair_scene(&HairSceneParams {
        global_hair_shadow: false,
        camera_hair_shadow: true,
        quality: AnimeQualityPreset::WebLow,
        hair_marker: false,
        proxy_quad: true,
        hair_behind: false,
        tilted_face: false,
        light_dir: light_right,
        file_name: "hair_shadow_weblow_on.png",
    });
    let low_delta = max_channel_delta_in_region(&low_off, &low_on, proxy_inside);
    assert!(
        low_delta <= 1.0,
        "WebLow must disable the proxy hair shadow pass, got delta {low_delta:.2}"
    );

    // 4. Disabled switch is pixel-identical to a scene without hair markers.
    let no_marker = render_hair_scene(&HairSceneParams {
        global_hair_shadow: false,
        camera_hair_shadow: false,
        quality: AnimeQualityPreset::PcHigh,
        hair_marker: false,
        proxy_quad: false,
        hair_behind: false,
        tilted_face: false,
        light_dir: light_right,
        file_name: "hair_shadow_disabled_no_marker.png",
    });
    let disabled_delta =
        max_channel_delta_in_region(&base_right, &no_marker, PixelRegion::full(256, 256));
    assert!(
        disabled_delta <= 1.0,
        "disabled hair shadow must be pixel-identical to a marker-free baseline, got delta {disabled_delta:.2}"
    );

    // PNG artifacts reload and match dimensions.
    let reloaded =
        load_png(offscreen_output_path("hair_shadow_on_right.png")).expect("PNG should reload");
    assert_eq!((reloaded.width, reloaded.height), (256, 256));

    // Restore process-global defaults for any later in-process tests.
    bevy_hoyo_npr::set_global_render_features(bevy_hoyo_npr::AnimeRenderFeatures::default());

    let errors = capture.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[hair_shadow] captured ERROR log: {error}");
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
fn offscreen_hair_behind_face_never_casts_false_shadow() {
    let light_right = Vec3::new(0.35, 0.5, 1.0);
    // Baseline: hair marked but behind the face and the face tilted in depth
    // so the offset sample point has a different prepass depth than the
    // shaded fragment. Without mask depth-testing, hidden back hair would
    // leak a sharp cold-gray shadow onto the face.
    let hidden_off = render_hair_scene(&HairSceneParams {
        global_hair_shadow: false,
        camera_hair_shadow: false,
        quality: AnimeQualityPreset::PcHigh,
        hair_marker: true,
        proxy_quad: false,
        hair_behind: true,
        tilted_face: true,
        light_dir: light_right,
        file_name: "hair_shadow_behind_off.png",
    });
    let hidden_on = render_hair_scene(&HairSceneParams {
        global_hair_shadow: true,
        camera_hair_shadow: true,
        quality: AnimeQualityPreset::PcHigh,
        hair_marker: true,
        proxy_quad: false,
        hair_behind: true,
        tilted_face: true,
        light_dir: light_right,
        file_name: "hair_shadow_behind_on.png",
    });
    let (hidden_count, _, hidden_max_delta) = darkened_stats(&hidden_off, &hidden_on);
    let hidden_face_delta =
        max_channel_delta_in_region(&hidden_off, &hidden_on, PixelRegion::new(48, 40, 160, 176));
    println!(
        "[hair_shadow] behind-face darkened_count={hidden_count} max_delta={hidden_max_delta:.2} face_region_delta={hidden_face_delta:.2}"
    );
    assert_eq!(
        hidden_count, 0,
        "hair behind the face must not darken any face pixel, got {hidden_count} pixels"
    );
    assert!(
        hidden_face_delta <= 1.0,
        "hidden back hair must leave the tilted face pixel-identical, got delta {hidden_face_delta:.2}"
    );

    // Sanity: front hair with the same tilted face still casts a real shadow,
    // proving the depth-tested mask pass still writes visible front hair.
    let front_off = render_hair_scene(&HairSceneParams {
        global_hair_shadow: false,
        camera_hair_shadow: false,
        quality: AnimeQualityPreset::PcHigh,
        hair_marker: true,
        proxy_quad: false,
        hair_behind: false,
        tilted_face: true,
        light_dir: light_right,
        file_name: "hair_shadow_tilted_front_off.png",
    });
    let front_on = render_hair_scene(&HairSceneParams {
        global_hair_shadow: true,
        camera_hair_shadow: true,
        quality: AnimeQualityPreset::PcHigh,
        hair_marker: true,
        proxy_quad: false,
        hair_behind: false,
        tilted_face: true,
        light_dir: light_right,
        file_name: "hair_shadow_tilted_front_on.png",
    });
    let (front_count, _, front_max_delta) = darkened_stats(&front_off, &front_on);
    println!("[hair_shadow] front tilted-face count={front_count} max_delta={front_max_delta:.2}");
    assert!(
        front_count > 150,
        "front hair must still cast a visible shadow with depth-tested mask pass, got {front_count}"
    );
}
