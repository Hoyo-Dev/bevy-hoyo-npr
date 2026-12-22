//! `POST-01` LogC LUT post-process verification.
//!
//! CPU tests cover the LogC mapping boundaries, identity LUT round trip,
//! monotonic highlight compression, packed 2D strip coordinates, enablement
//! gating, the `ANIME_TONEMAPPING_NONLINEAR` diagnostic and safe
//! `MinimalPlugins` registration. The ignored GPU test renders offscreen and
//! compares `Tonemapping::Linear + LogcLut` against `Tonemapping::AcesFitted`,
//! switches synthetic LUTs against the CPU reference, verifies zero side
//! effects when disabled/missing, saves PNGs under `tests/output/` and checks
//! for wgpu validation errors.

mod common;

use std::sync::{Arc, Mutex};

use bevy::{
    app::{App, PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, RenderAssetUsages},
    camera::{CameraPlugin, Hdr, RenderTarget},
    core_pipeline::{
        CorePipelinePlugin,
        tonemapping::{DebandDither, Tonemapping},
    },
    diagnostic::FrameCountPlugin,
    ecs::system::RunSystemOnce,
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
    mesh::MeshPlugin,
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
use bevy_hoyo_npr::post::logc_lut::linear_to_logc;
use bevy_hoyo_npr::{
    ANIME_LOGC_LUT_SHADER_PATH, ANIME_TONEMAPPING_NONLINEAR, AnimeCameraPreset,
    AnimeLogcLutMaterial, AnimePostProcessPlugin, AnimeQualityPreset,
    HIGHLIGHT_COMPRESSION_STRENGTH, HIGHLIGHT_KNEE, LogcLutPass, LogcLutPlan,
    apply_logc_lut_camera_setup_system, eval_logc_lut_pixel, highlight_compress_channel,
    highlight_compress_rgb, identity_logc_lut, logc_lut_plan, logc_to_linear, lut_strip_size,
    lut_strip_slice_uv, lut_strip_tile_origin, sample_lut_2d_strip, sample_lut_3d,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion,
    offscreen_output_path,
};

const BACKGROUND_RGB: [u8; 3] = [16, 32, 72];
const OBJECT_REGION: PixelRegion = PixelRegion::new(112, 112, 32, 32);

// ---------------------------------------------------------------------------
// CPU unit tests
// ---------------------------------------------------------------------------

#[test]
fn logc_mapping_boundaries_match_reference_values() {
    assert!((linear_to_logc(0.0) - 0.06403765).abs() < 1e-5);
    assert!((linear_to_logc(0.18) - 0.39100704).abs() < 1e-5);
    assert!((linear_to_logc(1.0) - 0.5687816).abs() < 1e-5);
    assert!((linear_to_logc(4.0) - 0.7150978).abs() < 1e-5);
    assert_eq!(linear_to_logc(1000.0), 1.0);
    assert_eq!(linear_to_logc(100.0), 1.0);
    for x in [0.0, 0.18, 1.0, 4.0] {
        let logc = linear_to_logc(x);
        assert!((0.0..=1.0).contains(&logc));
        assert!((logc_to_linear(logc) - x).abs() < 1e-4);
    }
    let rgb = [0.0, 0.18, 4.0];
    assert_eq!(
        [
            linear_to_logc(rgb[0]),
            linear_to_logc(rgb[1]),
            linear_to_logc(rgb[2]),
        ],
        rgb.map(linear_to_logc)
    );
}

#[test]
fn identity_lut_round_trip_and_highlight_compression() {
    let size = 16;
    let tiles_per_row = 16;
    let lut = identity_logc_lut(size);
    for sample in [[0.01, 0.18, 0.5], [1.0, 0.25, 0.05], [4.0, 2.0, 0.1]] {
        let logc = sample.map(linear_to_logc);
        let sampled_3d = sample_lut_3d(&lut, size, logc);
        let sampled_2d = sample_lut_2d_strip(&lut, size, tiles_per_row, logc);
        for channel in 0..3 {
            assert!((sampled_3d[channel] - logc[channel]).abs() < 1e-3);
            assert!((sampled_2d[channel] - logc[channel]).abs() < 1e-3);
            assert!((logc_to_linear(sampled_2d[channel]) - sample[channel]).abs() < 0.02);
        }
        let graded = eval_logc_lut_pixel(sample, &lut, size, tiles_per_row, false);
        let graded_3d = eval_logc_lut_pixel(sample, &lut, size, tiles_per_row, true);
        assert!((0..3).all(|c| (graded[c] - graded_3d[c]).abs() < 1e-5));
        for channel in 0..3 {
            assert!((logc_to_linear(graded[channel]) - sample[channel]).abs() < 0.02);
        }
    }

    // Highlight compression: identity below the knee, strictly monotonic above.
    assert_eq!(HIGHLIGHT_KNEE, 1.0);
    let expected_at_two = 2.0 / (1.0 + HIGHLIGHT_COMPRESSION_STRENGTH);
    assert!((highlight_compress_channel(2.0) - expected_at_two).abs() < 1e-6);
    assert_eq!(highlight_compress_channel(0.0), 0.0);
    assert_eq!(highlight_compress_channel(0.75), 0.75);
    assert_eq!(highlight_compress_channel(HIGHLIGHT_KNEE), HIGHLIGHT_KNEE);
    let mut previous = highlight_compress_channel(HIGHLIGHT_KNEE);
    for step in 1..=40 {
        let x = HIGHLIGHT_KNEE + step as f32 * 0.25;
        let compressed = highlight_compress_channel(x);
        assert!(compressed > previous);
        assert!(compressed < x);
        previous = compressed;
    }
    let compressed_rgb = highlight_compress_rgb([0.5, 1.0, 4.0]);
    assert_eq!(compressed_rgb[0], 0.5);
    assert_eq!(compressed_rgb[1], 1.0);
    assert!(compressed_rgb[2] > 1.0 && compressed_rgb[2] < 4.0);
}

#[test]
fn packed_2d_strip_sampling_coordinates() {
    let size = 8;
    let tiles_per_row = 8;
    assert_eq!(lut_strip_size(size, tiles_per_row), [64, 8]);
    assert_eq!(lut_strip_tile_origin(0, size, tiles_per_row), [0, 0]);
    assert_eq!(lut_strip_tile_origin(3, size, tiles_per_row), [24, 0]);
    let origin_uv = lut_strip_slice_uv([0.0, 0.0], 3, size, tiles_per_row);
    assert!((origin_uv[0] - (3.0 * 8.0 + 0.5) / 64.0).abs() < 1e-6);
    assert!((origin_uv[1] - 0.5 / 8.0).abs() < 1e-6);
    let end_uv = lut_strip_slice_uv([1.0, 1.0], 3, size, tiles_per_row);
    assert!((end_uv[0] - (3.0 * 8.0 + 7.5) / 64.0).abs() < 1e-6);
    assert!((end_uv[1] - 7.5 / 8.0).abs() < 1e-6);

    // Tiles wrap to the next row when `tiles_per_row < size`.
    assert_eq!(lut_strip_size(8, 4), [32, 16]);
    assert_eq!(lut_strip_tile_origin(5, 8, 4), [8, 8]);
    let wrapped = lut_strip_slice_uv([0.0, 0.0], 5, 8, 4);
    assert!((wrapped[0] - 8.5 / 32.0).abs() < 1e-6);
    assert!((wrapped[1] - 8.5 / 16.0).abs() < 1e-6);

    // Out-of-range UV is clamped to the tile bounds.
    let clamped = lut_strip_slice_uv([-2.0, 3.0], 0, size, tiles_per_row);
    assert!((clamped[0] - 0.5 / 64.0).abs() < 1e-6);
    assert!((clamped[1] - 7.5 / 8.0).abs() < 1e-6);

    // A custom LUT is interpolated consistently between the 2D strip and 3D
    // references.
    let custom: Vec<[f32; 3]> = identity_logc_lut(4)
        .into_iter()
        .map(|[r, g, b]| [r * 0.8 + 0.1, g * 0.5 + 0.25, 1.0 - b])
        .collect();
    let reference = sample_lut_3d(&custom, 4, [0.5, 0.5, 0.5]);
    let strip = sample_lut_2d_strip(&custom, 4, 2, [0.5, 0.5, 0.5]);
    for channel in 0..3 {
        assert!((reference[channel] - strip[channel]).abs() < 1e-6);
    }
}

#[test]
fn plan_gating_covers_quality_handle_switch_and_tonemapping() {
    assert_eq!(
        ANIME_LOGC_LUT_SHADER_PATH,
        "embedded://bevy_hoyo_npr/shaders/logc_lut.wesl"
    );
    assert_eq!(ANIME_TONEMAPPING_NONLINEAR, "ANIME_TONEMAPPING_NONLINEAR");
    let linear = Some(Tonemapping::Linear);
    let aces = Some(Tonemapping::AcesFitted);
    assert_eq!(
        logc_lut_plan(AnimeQualityPreset::PcHigh, true, true, linear),
        LogcLutPlan {
            active: true,
            warn_nonlinear: false,
        }
    );
    assert!(logc_lut_plan(AnimeQualityPreset::MobileMedium, true, true, linear).active);
    assert!(!logc_lut_plan(AnimeQualityPreset::WebLow, true, true, linear).active);
    assert!(!logc_lut_plan(AnimeQualityPreset::PcHigh, true, false, linear).active);
    assert!(!logc_lut_plan(AnimeQualityPreset::PcHigh, false, true, linear).active);
    let nonlinear = logc_lut_plan(AnimeQualityPreset::PcHigh, true, true, aces);
    assert!(!nonlinear.active);
    assert!(nonlinear.warn_nonlinear);
    let _ = LogcLutPass;
    let _ = AnimeLogcLutMaterial::default();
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

impl<S> Layer<S> for LogCapture
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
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

fn minimal_post_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AnimePostProcessPlugin));
    app
}

#[test]
fn nonlinear_tonemapping_warns_once_and_skips_logc_lut() {
    let capture = LogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(capture.clone());

    let mut app = minimal_post_app();
    let camera = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            AnimeCameraPreset {
                enable_logc_lut: true,
                logc_lut: Some(Handle::default()),
                ..Default::default()
            },
            Tonemapping::AcesFitted,
        ))
        .id();

    {
        let _guard = tracing::subscriber::set_default(subscriber);
        app.world_mut()
            .run_system_once(apply_logc_lut_camera_setup_system)
            .expect("LogC LUT camera setup system runs");
    }
    let world = app.world();
    assert!(
        world.get::<AnimeLogcLutMaterial>(camera).is_none(),
        "non-linear tonemapping must skip LogcLutPass"
    );
    let records = capture.0.lock().expect("log mutex");
    let matches: Vec<&String> = records
        .iter()
        .filter(|record| record.contains(ANIME_TONEMAPPING_NONLINEAR))
        .collect();
    assert_eq!(
        matches.len(),
        1,
        "expected one `{ANIME_TONEMAPPING_NONLINEAR}` diagnostic, got: {records:#?}"
    );
}

#[test]
fn quality_handle_and_switch_gate_material_scheduling() {
    let mut app = minimal_post_app();
    let high_camera = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            AnimeCameraPreset {
                enable_logc_lut: true,
                logc_lut: Some(Handle::default()),
                ..Default::default()
            },
            AnimeQualityPreset::PcHigh,
            Tonemapping::Linear,
        ))
        .id();
    let low_camera = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            AnimeCameraPreset {
                enable_logc_lut: true,
                logc_lut: Some(Handle::default()),
                ..Default::default()
            },
            AnimeQualityPreset::WebLow,
            Tonemapping::Linear,
        ))
        .id();
    let no_lut_camera = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            AnimeCameraPreset {
                enable_logc_lut: true,
                logc_lut: None,
                ..Default::default()
            },
            Tonemapping::Linear,
        ))
        .id();
    let disabled_camera = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            AnimeCameraPreset {
                enable_logc_lut: false,
                logc_lut: Some(Handle::default()),
                ..Default::default()
            },
            AnimeQualityPreset::PcHigh,
            Tonemapping::Linear,
        ))
        .id();

    app.update();
    let world = app.world();
    assert!(world.get::<AnimeLogcLutMaterial>(high_camera).is_some());
    assert!(world.get::<AnimeLogcLutMaterial>(low_camera).is_none());
    assert!(world.get::<AnimeLogcLutMaterial>(no_lut_camera).is_none());
    assert!(world.get::<AnimeLogcLutMaterial>(disabled_camera).is_none());
}

#[test]
fn post_process_plugin_registers_safely_under_minimal_plugins() {
    let mut app = minimal_post_app();
    app.update();
    let camera = app
        .world_mut()
        .spawn((Camera3d::default(), Tonemapping::Linear))
        .id();
    app.update();
    assert!(
        app.world().get::<AnimeLogcLutMaterial>(camera).is_none(),
        "cameras without AnimeCameraPreset have zero side effects"
    );
}

// ---------------------------------------------------------------------------
// GPU offscreen test
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct LutSpec {
    size: u32,
    tiles_per_row: u32,
    data: Vec<[f32; 3]>,
}

impl LutSpec {
    fn identity(size: u32) -> Self {
        Self {
            size,
            tiles_per_row: size,
            data: identity_logc_lut(size),
        }
    }

    fn warm(size: u32) -> Self {
        let data = identity_logc_lut(size)
            .into_iter()
            .map(|[r, g, b]| [(r * 0.9).min(1.0), g * 0.55, b * 0.35])
            .collect();
        Self {
            size,
            tiles_per_row: size,
            data,
        }
    }

    fn quantized(&self) -> Vec<[f32; 3]> {
        self.data
            .iter()
            .map(|c| {
                [
                    f32::from(quantize_u8(c[0])) / 255.0,
                    f32::from(quantize_u8(c[1])) / 255.0,
                    f32::from(quantize_u8(c[2])) / 255.0,
                ]
            })
            .collect()
    }
}

fn quantize_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn build_lut_image(spec: &LutSpec) -> Image {
    let [width, height] = lut_strip_size(spec.size, spec.tiles_per_row);
    let mut bytes = vec![0u8; (width * height * 4) as usize];
    for z in 0..spec.size {
        let [origin_x, origin_y] = lut_strip_tile_origin(z, spec.size, spec.tiles_per_row);
        for y in 0..spec.size {
            for x in 0..spec.size {
                let index = ((z * spec.size + y) * spec.size + x) as usize;
                let color = spec.data[index];
                let px = origin_x + x;
                let py = origin_y + y;
                let pixel = ((py * width + px) * 4) as usize;
                bytes[pixel] = quantize_u8(color[0]);
                bytes[pixel + 1] = quantize_u8(color[1]);
                bytes[pixel + 2] = quantize_u8(color[2]);
                bytes[pixel + 3] = 255;
            }
        }
    }
    Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        bytes,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    )
}

fn srgb_encode_channel(linear: f32) -> f32 {
    let x = linear.clamp(0.0, 1.0);
    if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn expected_srgb_bytes(linear: [f32; 3]) -> [f32; 3] {
    [
        srgb_encode_channel(linear[0]) * 255.0,
        srgb_encode_channel(linear[1]) * 255.0,
        srgb_encode_channel(linear[2]) * 255.0,
    ]
}

fn pixel_saturation(rgb: [f32; 3]) -> f32 {
    let max = rgb[0].max(rgb[1]).max(rgb[2]);
    let min = rgb[0].min(rgb[1]).min(rgb[2]);
    if max > 0.0 { (max - min) / max } else { 0.0 }
}

fn pixel_hue(rgb: [f32; 3]) -> f32 {
    let [r, g, b] = rgb;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if delta <= 0.0 {
        return 0.0;
    }
    let mut h = if max == r {
        (g - b) / delta
    } else if max == g {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    h /= 6.0;
    if h < 0.0 {
        h += 1.0;
    }
    h
}

fn hue_distance(a: f32, b: f32) -> f32 {
    let d = (a - b).abs();
    d.min(1.0 - d)
}

fn new_logc_offscreen(
    config: OffscreenConfig,
    quality: AnimeQualityPreset,
    enable_logc_lut: bool,
    lut: Option<&LutSpec>,
    tonemapping: Tonemapping,
    hdr: bool,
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
    app.add_plugins(AnimePostProcessPlugin);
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

    let lut_handle = lut.map(|spec| {
        let image = build_lut_image(spec);
        app.world_mut().resource_mut::<Assets<Image>>().add(image)
    });
    let camera_preset = AnimeCameraPreset {
        enable_logc_lut,
        logc_lut: lut_handle,
        ..Default::default()
    };
    let mut camera = app.world_mut().spawn((
        Camera3d::default(),
        Camera {
            clear_color: ClearColorConfig::Custom(config.clear_color),
            ..default()
        },
        RenderTarget::Image(target.clone().into()),
        Msaa::Off,
        tonemapping,
        DebandDither::Disabled,
        camera_preset,
        quality,
        Transform::from_xyz(0.0, 0.0, config.camera_distance).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    if hdr {
        camera.insert(Hdr);
    }

    OffscreenApp {
        app,
        target,
        config,
        adapter,
    }
}

fn spawn_unlit_cube(app: &mut App, linear_rgb: [f32; 3]) {
    let cube = app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(Cuboid::new(2.0, 2.0, 2.0));
    let material = app
        .world_mut()
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial {
            base_color: Color::linear_rgb(linear_rgb[0], linear_rgb[1], linear_rgb[2]),
            unlit: true,
            ..Default::default()
        });
    app.world_mut()
        .spawn((Mesh3d(cube), MeshMaterial3d(material)));
}

#[allow(clippy::too_many_arguments)]
fn render_logc_scene(
    quality: AnimeQualityPreset,
    enable_logc_lut: bool,
    lut: Option<&LutSpec>,
    tonemapping: Tonemapping,
    hdr: bool,
    scene_linear: [f32; 3],
    file_name: &'static str,
) -> CapturedImage {
    let mut offscreen = new_logc_offscreen(
        OffscreenConfig {
            width: 256,
            height: 256,
            clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
            camera_distance: 5.0,
            ..OffscreenConfig::default()
        },
        quality,
        enable_logc_lut,
        lut,
        tonemapping,
        hdr,
    );
    spawn_unlit_cube(&mut offscreen.app, scene_linear);
    let image = offscreen
        .capture()
        .unwrap_or_else(|err| panic!("LogC LUT capture failed: {err}"));
    let output = offscreen_output_path(file_name);
    image
        .save_png(&output)
        .unwrap_or_else(|err| panic!("failed to save {}: {err}", output.display()));
    image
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
fn offscreen_logc_lut_vs_aces_lut_switching_and_zero_side_effects() {
    let capture = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(capture.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    // 1. Bright, saturated cyan-green HDR scene: ACES desaturates and shifts
    //    its hue, while Linear + LogC LUT preserves saturation/hue.
    let saturated_scene = [0.02, 5.0, 2.0];
    let identity = LutSpec::identity(16);
    let logc_image = render_logc_scene(
        AnimeQualityPreset::PcHigh,
        true,
        Some(&identity),
        Tonemapping::Linear,
        true,
        saturated_scene,
        "logc_lut_linear_identity.png",
    );
    let aces_image = render_logc_scene(
        AnimeQualityPreset::PcHigh,
        true,
        Some(&identity),
        Tonemapping::AcesFitted,
        true,
        saturated_scene,
        "logc_lut_aces_fitted.png",
    );
    let logc_rgb = logc_image
        .region_mean_rgb(OBJECT_REGION)
        .expect("object region in bounds");
    let aces_rgb = aces_image
        .region_mean_rgb(OBJECT_REGION)
        .expect("object region in bounds");
    let logc_sat = pixel_saturation(logc_rgb);
    let aces_sat = pixel_saturation(aces_rgb);
    let logc_hue = pixel_hue(logc_rgb);
    let aces_hue = pixel_hue(aces_rgb);
    let scene_hue = pixel_hue(saturated_scene.map(srgb_encode_channel));
    println!(
        "[logc_lut] linear+logc rgb={logc_rgb:?} sat={logc_sat:.3} hue={logc_hue:.3}; \
         aces rgb={aces_rgb:?} sat={aces_sat:.3} hue={aces_hue:.3}"
    );
    assert!(
        logc_sat > 0.35,
        "LogC LUT must keep the bright scene saturated, got {logc_sat:.3}"
    );
    assert!(
        logc_sat > aces_sat + 0.2,
        "ACES must visibly desaturate this bright scene (logc {logc_sat:.3} vs aces {aces_sat:.3})"
    );
    assert!(
        hue_distance(logc_hue, scene_hue) < 0.12,
        "LogC LUT hue must stay close to the source hue"
    );
    assert!(
        hue_distance(logc_hue, aces_hue) > 0.02,
        "ACES hue must differ measurably from the LogC LUT result"
    );
    let scene_delta = max_channel_delta_in_region(
        &logc_image,
        &aces_image,
        PixelRegion::full(logc_image.width, logc_image.height),
    );
    assert!(
        scene_delta > 30.0,
        "Linear+LogcLut and ACES must render visibly different pixels, got delta {scene_delta:.2}"
    );

    // 2. Switch between identity and warm synthetic LUTs: the output changes
    //    significantly and matches the CPU reference pixel prediction.
    let lut_scene = [0.6, 0.3, 0.15];
    let warm = LutSpec::warm(16);
    let identity_lut_result = render_logc_scene(
        AnimeQualityPreset::PcHigh,
        true,
        Some(&identity),
        Tonemapping::Linear,
        true,
        lut_scene,
        "logc_lut_identity_scene.png",
    );
    let warm_lut_result = render_logc_scene(
        AnimeQualityPreset::PcHigh,
        true,
        Some(&warm),
        Tonemapping::Linear,
        true,
        lut_scene,
        "logc_lut_warm_scene.png",
    );
    let identity_quantized = identity.quantized();
    let warm_quantized = warm.quantized();
    for (label, image, quantized) in [
        ("identity", &identity_lut_result, &identity_quantized),
        ("warm", &warm_lut_result, &warm_quantized),
    ] {
        let actual = image
            .region_mean_rgb(OBJECT_REGION)
            .expect("object region in bounds");
        let graded = eval_logc_lut_pixel(
            lut_scene,
            quantized,
            identity.size,
            identity.tiles_per_row,
            false,
        );
        let expected = expected_srgb_bytes(graded);
        println!("[logc_lut] {label} actual={actual:?} expected={expected:?}");
        for channel in 0..3 {
            assert!(
                (actual[channel] - expected[channel]).abs() < 12.0,
                "{label} channel {channel} mismatch: actual {} expected {}",
                actual[channel],
                expected[channel]
            );
        }
    }
    let lut_switch_delta =
        max_channel_delta_in_region(&identity_lut_result, &warm_lut_result, OBJECT_REGION);
    assert!(
        lut_switch_delta > 20.0,
        "switching identity -> warm LUT must change object pixels significantly, got {lut_switch_delta:.2}"
    );

    // 3. Missing LUT handle, disabled switch and WebLow all skip the pass with
    //    zero side effects relative to the baseline render.
    let baseline = render_logc_scene(
        AnimeQualityPreset::PcHigh,
        true,
        None,
        Tonemapping::Linear,
        true,
        lut_scene,
        "logc_lut_disabled_baseline.png",
    );
    let disabled = render_logc_scene(
        AnimeQualityPreset::PcHigh,
        false,
        Some(&identity),
        Tonemapping::Linear,
        true,
        lut_scene,
        "logc_lut_disabled_switch.png",
    );
    let web_low = render_logc_scene(
        AnimeQualityPreset::WebLow,
        true,
        Some(&identity),
        Tonemapping::Linear,
        true,
        lut_scene,
        "logc_lut_weblow.png",
    );
    let full = PixelRegion::full(baseline.width, baseline.height);
    for (label, image) in [("disabled", &disabled), ("web_low", &web_low)] {
        let delta = max_channel_delta_in_region(&baseline, image, full);
        assert!(
            delta <= 1.0,
            "{label} must be pixel-identical to the no-LUT baseline, got delta {delta:.2}"
        );
    }

    let errors = capture.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[logc_lut] captured ERROR log: {error}");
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
