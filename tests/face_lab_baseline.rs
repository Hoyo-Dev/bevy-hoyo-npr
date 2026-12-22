//! M3 facial feature degradation baseline regression test (`FACE-05`).
//!
//! Ignored by the default CPU gate; run with `.\scripts\check.ps1 -Gpu`.
//! Renders the face-lab proxy scene under the three quality/degradation
//! combinations (PcHigh full face features, MobileMedium proxy hair shadow,
//! WebLow minimal base face material), compares region means against the
//! committed 256x256 baselines in `tests/baselines/m3_*.png`, asserts each
//! quality plan/switch combination, verifies the three renders are visibly
//! distinguishable, and asserts zero wgpu validation errors.

mod common;

use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};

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
    gizmos::GizmoPlugin,
    gltf::GltfPlugin,
    image::ImagePlugin,
    light::LightPlugin,
    log::{
        tracing::{
            self, Event as TracingEvent, Level, Subscriber,
            field::{Field, Visit},
        },
        tracing_subscriber::prelude::*,
    },
    mesh::{Indices, MeshPlugin},
    pbr::{ContactShadows, PbrPlugin},
    prelude::*,
    render::{
        RenderPlugin,
        render_resource::{
            Extent3d, PrimitiveTopology, TextureDimension, TextureFormat, TextureUsages,
        },
        renderer::{RenderAdapterInfo, RenderDevice},
    },
    time::TimePlugin,
    transform::TransformPlugin,
    world_serialization::WorldSerializationPlugin,
};
use bevy_hoyo_npr::{
    AnimeCameraPreset, AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeDayNight,
    AnimeEyebrowOverlay, AnimeHairPart, AnimeHairShadowProxy, AnimeMaterialConfig,
    AnimeMaterialKind, AnimePreset, AnimeQualityPreset, AnimeRenderFeatures,
    CharacterCloseupShadowTarget, CharacterPosmPlan, CharacterPosmRegistry, ContactShadowPlan,
    HairShadowPlan, StencilSupport, set_global_render_features,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, OffscreenResult, PixelRegion,
    load_png, offscreen_output_path,
};

const RENDER_SIZE: u32 = 256;
const BACKGROUND_RGB: [u8; 3] = [16, 32, 72];
const CAMERA_DISTANCE: f32 = 3.0;
const LIGHT_DIR: [f32; 3] = [0.35, 0.5, 1.0];

/// Region means must stay within this many sRGB byte units of the baseline.
const BASELINE_TOLERANCE: f32 = 10.0;

const BACKGROUND_REGION: PixelRegion = PixelRegion::new(8, 8, 32, 32);
const BANGS_REGION: PixelRegion = PixelRegion::new(110, 74, 28, 14);
const EYEBROW_REGION: PixelRegion = PixelRegion::new(80, 110, 96, 14);
const PROXY_REGION: PixelRegion = PixelRegion::new(92, 152, 72, 22);
const FACE_REGION: PixelRegion = PixelRegion::new(104, 192, 48, 16);

const REGIONS: [(&str, PixelRegion); 5] = [
    ("background", BACKGROUND_REGION),
    ("bangs", BANGS_REGION),
    ("eyebrow", EYEBROW_REGION),
    ("proxy", PROXY_REGION),
    ("face", FACE_REGION),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    HighFull,
    MediumProxy,
    LowMinimal,
}

impl Scenario {
    const ALL: [Self; 3] = [Self::HighFull, Self::MediumProxy, Self::LowMinimal];

    const fn quality(self) -> AnimeQualityPreset {
        match self {
            Self::HighFull => AnimeQualityPreset::PcHigh,
            Self::MediumProxy => AnimeQualityPreset::MobileMedium,
            Self::LowMinimal => AnimeQualityPreset::WebLow,
        }
    }

    const fn file_name(self) -> &'static str {
        match self {
            Self::HighFull => "m3_high_full.png",
            Self::MediumProxy => "m3_medium_proxy.png",
            Self::LowMinimal => "m3_low_minimal.png",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::HighFull => "high_full",
            Self::MediumProxy => "medium_proxy",
            Self::LowMinimal => "low_minimal",
        }
    }

    const fn eyebrow_overlay(self) -> bool {
        matches!(self, Self::HighFull)
    }

    const fn render_features(self) -> AnimeRenderFeatures {
        match self {
            Self::HighFull => AnimeRenderFeatures {
                depth_edge_light: true,
                hair_shadow: true,
            },
            Self::MediumProxy => AnimeRenderFeatures {
                depth_edge_light: true,
                hair_shadow: false,
            },
            Self::LowMinimal => AnimeRenderFeatures {
                depth_edge_light: false,
                hair_shadow: false,
            },
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PassStatus {
    hair_plan: HairShadowPlan,
    contact_plan: ContactShadowPlan,
    posm_plan: CharacterPosmPlan,
    depth_prepass: bool,
    normal_prepass: bool,
    contact_shadows_component: bool,
    posm_registry_len: usize,
    eyebrow_overlay_meshes: usize,
}

struct RenderOutput {
    image: CapturedImage,
    stencil_support: StencilSupport,
    passes: PassStatus,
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
        if !matches!(*event.metadata().level(), Level::ERROR | Level::WARN) {
            return;
        }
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

fn normalized(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / len, v[1] / len, v[2] / len]
}

fn new_face_offscreen(config: OffscreenConfig, scenario: Scenario) -> OffscreenApp {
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
    app.add_plugins((WorldSerializationPlugin, AnimeCharacterPlugin));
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
        "[face_lab_baseline] scenario={} wgpu backend={} adapter={} device_type={} driver={}",
        scenario.label(),
        adapter.backend,
        adapter.adapter,
        adapter.device_type,
        adapter.driver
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
        AnimeCameraPreset {
            enable_depth_edge_light: true,
            enable_hair_shadow: true,
            enable_eyebrow_overlay: true,
            enable_outline: false,
            enable_contact_shadows: true,
            enable_character_posm: true,
            enable_logc_lut: false,
            ..AnimeCameraPreset::default()
        },
        scenario.quality(),
        Transform::from_xyz(0.0, 0.0, CAMERA_DISTANCE).looking_at(Vec3::ZERO, Vec3::Y),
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

fn make_anime_material(
    world: &mut World,
    base_rgb: [u8; 4],
    kind: AnimeMaterialKind,
) -> Handle<AnimeCharacterMaterial> {
    let mut images = world.resource_mut::<Assets<Image>>();
    let base_color = images.add(solid_image(base_rgb, TextureFormat::Rgba8UnormSrgb));
    let ramp_lut = images.add(solid_image([255, 255, 255, 255], TextureFormat::Rgba8Unorm));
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
}

fn setup_scene(offscreen: &mut OffscreenApp, scenario: Scenario) {
    let face_mesh = quad_mesh(0.8, 0.9);
    let eyebrow_mesh = quad_mesh(0.55, 0.10);
    let bangs_mesh = quad_mesh(0.62, 0.34);
    let proxy_mesh = quad_mesh(0.5, 0.28);

    let world = offscreen.app.world_mut();
    world.insert_resource(AnimeDayNight { weight: 0.0 });

    let face_material = make_anime_material(world, [214, 176, 166, 255], AnimeMaterialKind::Face);
    let hair_material = make_anime_material(world, [196, 48, 56, 255], AnimeMaterialKind::Hair);
    let eyebrow_material = world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial {
            base_color: Color::srgb_u8(35, 35, 45),
            unlit: true,
            ..StandardMaterial::default()
        });

    let (face_mesh, eyebrow_mesh, bangs_mesh, proxy_mesh) = {
        let mut meshes = world.resource_mut::<Assets<Mesh>>();
        (
            meshes.add(face_mesh),
            meshes.add(eyebrow_mesh),
            meshes.add(bangs_mesh),
            meshes.add(proxy_mesh),
        )
    };

    world.spawn((
        Mesh3d(face_mesh),
        MeshMaterial3d(face_material),
        Name::new("Face"),
    ));
    let mut eyebrow_entity = world.spawn((
        Mesh3d(eyebrow_mesh),
        MeshMaterial3d(eyebrow_material),
        Transform::from_xyz(0.0, 0.10, 0.10),
        Name::new("Eyebrow"),
    ));
    if scenario.eyebrow_overlay() {
        eyebrow_entity.insert(AnimeEyebrowOverlay);
    }
    world.spawn((
        Mesh3d(bangs_mesh),
        MeshMaterial3d(hair_material),
        AnimeHairPart,
        Transform::from_xyz(0.0, 0.22, 0.30),
        Name::new("Bangs"),
    ));
    world.spawn((
        Mesh3d(proxy_mesh),
        AnimeHairShadowProxy,
        Transform::from_xyz(0.0, -0.22, 0.20),
        Name::new("HairShadowProxy"),
    ));
    world.spawn((
        CharacterCloseupShadowTarget::new(Vec3::new(0.0, -0.05, 0.1), Vec3::new(0.9, 0.9, 0.4)),
        Transform::IDENTITY,
        GlobalTransform::default(),
        Name::new("CharacterPOSMTarget"),
    ));

    let light_dir = normalized(LIGHT_DIR);
    let light_transform = Transform::from_xyz(
        light_dir[0] * 10.0,
        light_dir[1] * 10.0,
        light_dir[2] * 10.0,
    )
    .looking_at(Vec3::ZERO, Vec3::Y);
    world.spawn((
        DirectionalLight {
            illuminance: 10_000.0,
            shadow_maps_enabled: false,
            ..default()
        },
        light_transform,
    ));
}

fn render_scenario(scenario: Scenario) -> OffscreenResult<RenderOutput> {
    set_global_render_features(scenario.render_features());
    let mut offscreen = new_face_offscreen(
        OffscreenConfig {
            width: RENDER_SIZE,
            height: RENDER_SIZE,
            clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
            camera_distance: CAMERA_DISTANCE,
            ..OffscreenConfig::default()
        },
        scenario,
    );
    setup_scene(&mut offscreen, scenario);

    let image = offscreen.capture()?;
    let world = offscreen.app.world_mut();
    let stencil_support = {
        let render_device = world.resource::<RenderDevice>();
        StencilSupport::probe_render_device(render_device)
    };

    let (hair_plan, contact_plan, posm_plan, depth_prepass, normal_prepass, contact_shadows) = {
        let mut query = world.query_filtered::<(
            &AnimeCameraPreset,
            &HairShadowPlan,
            &ContactShadowPlan,
            &CharacterPosmPlan,
            Option<&DepthPrepass>,
            Option<&NormalPrepass>,
            Option<&ContactShadows>,
        ), With<Camera3d>>();
        let mut iter = query.iter(world);
        let (
            _preset,
            hair_plan,
            contact_plan,
            posm_plan,
            depth_prepass,
            normal_prepass,
            contact_shadows,
        ) = iter.next().ok_or("offscreen camera missing after render")?;
        if iter.next().is_some() {
            return Err("expected a single main camera with face plans".into());
        }
        (
            *hair_plan,
            *contact_plan,
            *posm_plan,
            depth_prepass.is_some(),
            normal_prepass.is_some(),
            contact_shadows.is_some(),
        )
    };

    let posm_registry_len = world
        .get_resource::<CharacterPosmRegistry>()
        .map(CharacterPosmRegistry::len)
        .unwrap_or(0);
    let eyebrow_overlay_meshes = {
        let mut query = world.query_filtered::<Entity, With<AnimeEyebrowOverlay>>();
        query.iter(world).count()
    };

    Ok(RenderOutput {
        image,
        stencil_support,
        passes: PassStatus {
            hair_plan,
            contact_plan,
            posm_plan,
            depth_prepass,
            normal_prepass,
            contact_shadows_component: contact_shadows,
            posm_registry_len,
            eyebrow_overlay_meshes,
        },
    })
}

fn region_means(image: &CapturedImage) -> std::collections::HashMap<&'static str, [f32; 3]> {
    REGIONS
        .iter()
        .map(|(label, region)| {
            (
                *label,
                image
                    .region_mean_rgb(*region)
                    .unwrap_or_else(|err| panic!("region `{label}` should be in bounds: {err}")),
            )
        })
        .collect()
}

fn format_mean(mean: [f32; 3]) -> String {
    format!("[{:.2}, {:.2}, {:.2}]", mean[0], mean[1], mean[2])
}

fn count_changed_pixels(a: &CapturedImage, b: &CapturedImage, threshold: u8) -> u64 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let mut changed = 0u64;
    for (pa, pb) in a
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.pixels.as_chunks::<4>().0.iter())
    {
        let delta = (0..3)
            .map(|channel| pa[channel].abs_diff(pb[channel]))
            .max()
            .unwrap_or(0);
        if delta > threshold {
            changed += 1;
        }
    }
    changed
}

fn region_delta(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3)
        .map(|channel| (a[channel] - b[channel]).abs())
        .fold(0.0_f32, f32::max)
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
fn face_lab_gpu_offscreen_matches_baselines_and_degrades_by_quality() {
    let capture = LogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(capture.clone());
    let _ = tracing::subscriber::set_global_default(subscriber);

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut rendered: Vec<(Scenario, RenderOutput)> = Vec::new();

    for scenario in Scenario::ALL {
        let output = render_scenario(scenario).unwrap_or_else(|err| {
            let records = capture.0.lock().expect("log capture mutex");
            panic!("face_lab render failed for {scenario:?}: {err}\nlogs: {records:#?}");
        });
        assert_eq!(
            (output.image.width, output.image.height),
            (RENDER_SIZE, RENDER_SIZE)
        );
        let output_path = offscreen_output_path(scenario.file_name());
        output
            .image
            .save_png(&output_path)
            .unwrap_or_else(|err| panic!("failed to save {}: {err}", output_path.display()));
        rendered.push((scenario, output));
    }

    for (scenario, output) in &rendered {
        let file_name = scenario.file_name();
        let baseline_path = repo_root.join("tests/baselines").join(file_name);
        assert!(
            baseline_path.is_file(),
            "missing baseline PNG {}; regenerate with `cargo run --example face_lab -- --update-baselines`",
            baseline_path.display()
        );
        let baseline_bytes = fs::metadata(&baseline_path)
            .unwrap_or_else(|err| panic!("stat {}: {err}", baseline_path.display()))
            .len();
        assert!(
            baseline_bytes < 32 * 1024,
            "baseline {} must stay small (< 32 KiB), got {baseline_bytes} bytes",
            baseline_path.display()
        );
        let committed = load_png(&baseline_path).unwrap_or_else(|err| {
            panic!("failed to load baseline {}: {err}", baseline_path.display())
        });
        assert_eq!(
            (committed.width, committed.height),
            (RENDER_SIZE, RENDER_SIZE)
        );

        let captured_means = region_means(&output.image);
        let committed_means = region_means(&committed);
        println!(
            "[face_lab_baseline] {file_name} captured: {}",
            REGIONS
                .iter()
                .map(|(label, _)| format!("{label}={}", format_mean(captured_means[label])))
                .collect::<Vec<_>>()
                .join(", ")
        );
        for (label, _) in REGIONS {
            let a = captured_means[label];
            let b = committed_means[label];
            for channel in 0..3 {
                let delta = (a[channel] - b[channel]).abs();
                assert!(
                    delta <= BASELINE_TOLERANCE,
                    "{file_name} region `{label}` channel {channel} differs from baseline: \
                     captured {} vs baseline {} (delta {delta:.2} > tolerance {BASELINE_TOLERANCE})",
                    format_mean(a),
                    format_mean(b)
                );
            }
        }
        let background = captured_means["background"];
        for channel in 0..3 {
            assert!(
                (background[channel] - f32::from(BACKGROUND_RGB[channel])).abs() <= 12.0,
                "{file_name} background mean {} must match clear color {:?}",
                format_mean(background),
                BACKGROUND_RGB
            );
        }
    }

    // Quality/switch plan assertions per degradation tier.
    let (_, high) = &rendered[0];
    assert_eq!(
        high.passes.hair_plan,
        HairShadowPlan {
            screen_space_hair_shadow: true,
            proxy_hair_shadow: true,
        },
        "PcHigh must enable the screen-space hair mask and proxy pass"
    );
    assert!(high.passes.contact_plan.enabled);
    assert!(high.passes.posm_plan.enabled);
    assert_eq!(high.passes.posm_registry_len, 1);
    assert!(high.passes.depth_prepass && high.passes.normal_prepass);
    assert!(high.passes.contact_shadows_component);
    assert_eq!(high.passes.eyebrow_overlay_meshes, 1);
    assert_ne!(
        high.stencil_support,
        StencilSupport::Disabled,
        "PcHigh eyebrow-through-bangs baseline requires a supported depth-stencil format"
    );

    let (_, medium) = &rendered[1];
    assert_eq!(
        medium.passes.hair_plan,
        HairShadowPlan {
            screen_space_hair_shadow: false,
            proxy_hair_shadow: true,
        },
        "MobileMedium must disable the screen-space mask but keep the proxy pass"
    );
    assert!(medium.passes.contact_plan.enabled);
    assert!(!medium.passes.posm_plan.enabled);
    assert_eq!(medium.passes.posm_registry_len, 0);
    assert!(medium.passes.depth_prepass && medium.passes.normal_prepass);
    assert!(medium.passes.contact_shadows_component);
    assert_eq!(medium.passes.eyebrow_overlay_meshes, 0);

    let (_, low) = &rendered[2];
    assert_eq!(
        low.passes.hair_plan,
        HairShadowPlan {
            screen_space_hair_shadow: false,
            proxy_hair_shadow: false,
        },
        "WebLow must disable every hair shadow path"
    );
    assert!(!low.passes.contact_plan.enabled);
    assert!(!low.passes.posm_plan.enabled);
    assert_eq!(low.passes.posm_registry_len, 0);
    assert!(!low.passes.depth_prepass && !low.passes.normal_prepass);
    assert!(!low.passes.contact_shadows_component);
    assert_eq!(low.passes.eyebrow_overlay_meshes, 0);

    // The three degradation combinations must be substantially distinct.
    let (high_means, medium_means, low_means) = (
        region_means(&high.image),
        region_means(&medium.image),
        region_means(&low.image),
    );
    let high_medium = count_changed_pixels(&high.image, &medium.image, 8);
    let medium_low = count_changed_pixels(&medium.image, &low.image, 8);
    let high_low = count_changed_pixels(&high.image, &low.image, 8);
    println!(
        "[face_lab_baseline] changed_pixels high_vs_medium={high_medium} \
         medium_vs_low={medium_low} high_vs_low={high_low}"
    );
    assert!(
        high_medium >= 300,
        "PcHigh and MobileMedium renders must differ on at least 300 pixels, got {high_medium}"
    );
    assert!(
        medium_low >= 300,
        "MobileMedium and WebLow renders must differ on at least 300 pixels, got {medium_low}"
    );
    assert!(
        high_low >= 600,
        "PcHigh and WebLow renders must differ on at least 600 pixels, got {high_low}"
    );

    let eyebrow_delta = region_delta(high_means["eyebrow"], medium_means["eyebrow"]);
    let proxy_delta = region_delta(medium_means["proxy"], low_means["proxy"]);
    println!(
        "[face_lab_baseline] eyebrow_region high_vs_medium delta={eyebrow_delta:.2} \
         proxy_region medium_vs_low delta={proxy_delta:.2}"
    );
    assert!(
        eyebrow_delta >= 20.0,
        "eyebrow overlay must clearly show in PcHigh over bangs, delta {eyebrow_delta:.2}"
    );
    assert!(
        proxy_delta >= 8.0,
        "AnimeHairShadowProxy multiply pass must visibly darken the face on MobileMedium, \
         delta {proxy_delta:.2}"
    );

    // Restore process-global render feature defaults before inspecting logs.
    set_global_render_features(AnimeRenderFeatures::default());

    let records = capture.0.lock().expect("log capture mutex");
    let wgpu_errors: Vec<&String> = records
        .iter()
        .filter(|record| is_wgpu_validation_error(record))
        .collect();
    assert!(
        wgpu_errors.is_empty(),
        "expected no wgpu validation errors in logs, got: {wgpu_errors:#?}"
    );
}
