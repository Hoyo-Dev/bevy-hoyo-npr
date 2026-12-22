//! M3 integration example: facial feature quality grades and degradation
//! baselines (`FACE-05`).
//!
//! The example is headless by default. It renders the same face-lab proxy
//! scene (face, bangs, eyebrow overlay and hair-shadow proxy geometry) under
//! the three quality grades and writes 256x256 PNG baselines:
//!
//! 1. `m3_high_full.png` — `PcHigh`: stencil eyebrow-through-bangs overlay,
//!    screen-space bang shadow mask + shader sampling, `ContactShadows` and
//!    POSM close-up shadows enabled;
//! 2. `m3_medium_proxy.png` — `MobileMedium`: eyebrow overlay and screen-space
//!    hair mask disabled, `AnimeHairShadowProxy` multiply-blend proxy pass
//!    enabled, `ContactShadows` enabled, POSM disabled;
//! 3. `m3_low_minimal.png` — `WebLow`: all advanced face/prepass/shadow
//!    features disabled, only the base face material remains.
//!
//! Run from the repository root:
//!
//! ```powershell
//! cargo run --example face_lab
//! cargo run --example face_lab -- --update-baselines
//! ```
//!
//! By default the PNGs are written to `tests/output/` (git-ignored).
//! `--update-baselines` writes them to `tests/baselines/` instead.

#[path = "../tests/common/offscreen.rs"]
mod offscreen;

use std::{env, fs, path::PathBuf};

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
use offscreen::{AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, OffscreenResult};

/// Render target size shared with the committed `m3_*.png` baselines.
const RENDER_SIZE: u32 = 256;
/// Background clear color used by the M3 baselines.
const BACKGROUND_RGB: [u8; 3] = [16, 32, 72];
/// Camera distance along +Z.
const CAMERA_DISTANCE: f32 = 3.0;
/// Directional light direction (surface towards light), matching FACE-02.
const LIGHT_DIR: [f32; 3] = [0.35, 0.5, 1.0];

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
    adapter: AdapterSnapshot,
    stencil_support: StencilSupport,
    passes: PassStatus,
}

fn usage() {
    println!(
        "Usage: cargo run --example face_lab -- [--headless] [--update-baselines]\n\
         \n\
         --headless           Render windowless offscreen (default).\n\
         --update-baselines   Write tests/baselines/m3_high_full.png,\n\
         \x20                    m3_medium_proxy.png and m3_low_minimal.png instead\n\
         \x20                    of tests/output/."
    );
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
    let adapter = offscreen.adapter.clone();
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
        adapter,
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

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut update_baselines = false;
    for arg in env::args().skip(1) {
        match arg.as_str() {
            "--headless" => {}
            "--update-baselines" => update_baselines = true,
            "--help" | "-h" => {
                usage();
                return Ok(());
            }
            other => {
                eprintln!("unknown argument `{other}`");
                usage();
                std::process::exit(2);
            }
        }
    }

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let output_dir = if update_baselines {
        repo_root.join("tests/baselines")
    } else {
        repo_root.join("tests/output")
    };
    fs::create_dir_all(&output_dir)?;

    for scenario in Scenario::ALL {
        let output = render_scenario(scenario)?;
        let path = output_dir.join(scenario.file_name());
        output.image.save_png(&path)?;
        println!(
            "[face_lab] scenario={} quality={} saved {} ({}x{})",
            scenario.label(),
            scenario.quality().as_str(),
            path.display(),
            output.image.width,
            output.image.height
        );
        println!(
            "[face_lab] scenario={} backend={} adapter={} device_type={} stencil_support={:?}",
            scenario.label(),
            output.adapter.backend,
            output.adapter.adapter,
            output.adapter.device_type,
            output.stencil_support
        );
        println!(
            "[face_lab] scenario={} hair_plan(screen={},proxy={}) contact={} posm={} prepass(depth={},normal={}) contact_component={} posm_registry={} eyebrow_overlay_meshes={}",
            scenario.label(),
            output.passes.hair_plan.screen_space_hair_shadow,
            output.passes.hair_plan.proxy_hair_shadow,
            output.passes.contact_plan.enabled,
            output.passes.posm_plan.enabled,
            output.passes.depth_prepass,
            output.passes.normal_prepass,
            output.passes.contact_shadows_component,
            output.passes.posm_registry_len,
            output.passes.eyebrow_overlay_meshes,
        );
    }

    // Restore process-global render feature defaults.
    set_global_render_features(AnimeRenderFeatures::default());
    Ok(())
}
