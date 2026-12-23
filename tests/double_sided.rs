//! CPU + GPU regression tests for glTF `doubleSided` / `cull_mode` support.
//!
//! The ignored GPU test renders a thin quad from its back face and verifies:
//! - a double-sided material is visible from the back and its flipped normal
//!   lights the surface (no black back face);
//! - a single-sided material is still back-face culled;
//! - no wgpu validation/rendering errors are logged.

mod common;

use std::sync::{Arc, Mutex};

use bevy::{
    app::{App, PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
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
    AnimeCameraPreset, AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeMaterialConfig,
    AnimeMaterialKind, AnimePreset, AnimeRenderFeatures,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion,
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

fn new_double_sided_offscreen() -> OffscreenApp {
    let config = OffscreenConfig {
        width: 256,
        height: 256,
        clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
        camera_distance: 3.0,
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
        AnimeCameraPreset {
            enable_contact_shadows: false,
            enable_depth_edge_light: false,
            enable_hair_shadow: false,
            enable_eyebrow_overlay: false,
            enable_character_posm: false,
            enable_logc_lut: false,
            ..AnimeCameraPreset::default()
        },
        Transform::from_xyz(0.0, 0.0, config.camera_distance).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    OffscreenApp {
        app,
        target,
        config,
        adapter,
    }
}

fn quad_mesh() -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![
            [-0.8, -0.8, 0.0],
            [0.8, -0.8, 0.0],
            [0.8, 0.8, 0.0],
            [-0.8, 0.8, 0.0],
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

fn add_material(world: &mut World, double_sided: bool) -> Handle<AnimeCharacterMaterial> {
    let base_color = world.resource_mut::<Assets<Image>>().add(solid_image(
        [220, 150, 120, 255],
        TextureFormat::Rgba8UnormSrgb,
    ));
    // ILM: R=1 highlight, G=1 AO/shadow, B=0 disables hard specular, A=0 zone 0.
    let packed_map_a = world
        .resource_mut::<Assets<Image>>()
        .add(solid_image([255, 255, 0, 0], TextureFormat::Rgba8Unorm));
    let ramp_lut = world
        .resource_mut::<Assets<Image>>()
        .add(solid_image([255, 255, 255, 255], TextureFormat::Rgba8Unorm));
    let material = AnimeCharacterMaterial::new(
        AnimePreset::GenshinClassic,
        AnimeMaterialConfig {
            material_kind: AnimeMaterialKind::Body,
            packed_map_b_role: bevy_hoyo_npr::PackedMapBRole::Unused,
            ..Default::default()
        },
        base_color,
        None,
        Some(packed_map_a),
        None,
        ramp_lut,
        None,
    )
    .with_double_sided(double_sided);
    world
        .resource_mut::<Assets<AnimeCharacterMaterial>>()
        .add(material)
}

fn region_luminance(image: &CapturedImage, region: PixelRegion) -> f32 {
    let [r, g, b] = image
        .region_mean_rgb(region)
        .expect("region in image bounds");
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn render_quad(double_sided: bool, back_facing: bool) -> (CapturedImage, OffscreenApp) {
    let mut offscreen = new_double_sided_offscreen();
    let quad = {
        let world = offscreen.app.world_mut();
        let mesh = world.resource_mut::<Assets<Mesh>>().add(quad_mesh());
        let material = add_material(world, double_sided);
        let mut transform = Transform::IDENTITY;
        if back_facing {
            transform.rotation = Quat::from_rotation_y(std::f32::consts::PI);
        }
        world
            .spawn((Mesh3d(mesh), MeshMaterial3d(material), transform))
            .id()
    };
    let _ = quad;
    offscreen.app.world_mut().spawn((
        DirectionalLight {
            illuminance: 10_000.0,
            ..default()
        },
        Transform::from_xyz(0.0, 0.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    let image = offscreen
        .capture()
        .expect("double-sided offscreen capture should succeed");
    (image, offscreen)
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_double_sided_backface_is_visible_and_lit() {
    bevy_hoyo_npr::set_global_render_features(AnimeRenderFeatures {
        depth_edge_light: false,
        hair_shadow: false,
    });
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let region = PixelRegion::new(64, 64, 128, 128);
    let background = PixelRegion::new(4, 4, 20, 20);

    let (front_single, _) = render_quad(false, false);
    let (back_single, _) = render_quad(false, true);
    let (back_double, _) = render_quad(true, true);

    let front_luma = region_luminance(&front_single, region);
    let back_single_luma = region_luminance(&back_single, region);
    let back_double_luma = region_luminance(&back_double, region);
    let background_luma = region_luminance(&back_single, background);
    println!(
        "[double_sided] luminance front_single={front_luma:.2} back_single={back_single_luma:.2} \
         back_double={back_double_luma:.2} background={background_luma:.2}"
    );

    assert!(
        front_luma > 60.0,
        "front-facing single-sided control quad must be visible and lit, got {front_luma:.2}"
    );
    assert!(
        (back_single_luma - background_luma).abs() < 2.0,
        "single-sided material must still cull its back face \
         (back={back_single_luma:.2}, background={background_luma:.2})"
    );
    assert!(
        back_double_luma > 60.0,
        "double-sided back face must be visible and lit, got {back_double_luma:.2}"
    );
    assert!(
        (back_double_luma - front_luma).abs() <= 12.0,
        "flipped back-face normal should match the front-facing brightness \
         (back_double={back_double_luma:.2}, front={front_luma:.2})"
    );

    bevy_hoyo_npr::set_global_render_features(AnimeRenderFeatures::default());

    let errors = captured_errors.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[double_sided] captured ERROR log: {error}");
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
