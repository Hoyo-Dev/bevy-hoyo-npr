//! M4 integration example: three-tier quality grade comparison (`PERF-02`).
//!
//! The example is headless by default. It renders the same dual-preset
//! character scene (Genshin Classic + ZZZ Hybrid PBR materials, outlines,
//! face features and the LogC LUT post-process toggle) under the three
//! quality grades and writes 256x256 PNG baselines:
//!
//! 1. `m4_tier_high.png` — `PcHigh`: full prepass, depth edge light,
//!    `HairMaskPass`, `AnimeHairShadowProxy`, `EyebrowOverlayPass`,
//!    `ContactShadows`, POSM, LogC LUT, full outline and MatCap;
//! 2. `m4_tier_medium.png` — `MobileMedium`: prepass, depth edge light,
//!    proxy hair shadow, `ContactShadows`, LogC LUT, full outline and MatCap;
//!    screen-space hair mask, eyebrow overlay and POSM are off;
//! 3. `m4_tier_low.png` — `WebLow`: no prepass/edge light/hair shadow/eyebrow
//!    overlay/ContactShadows/POSM/LogC LUT/MatCap; only the basic outline and
//!    dual-preset main material remain.
//!
//! Run from the repository root:
//!
//! ```powershell
//! cargo run --example quality_tiers
//! cargo run --example quality_tiers -- --update-baselines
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
            TextureViewDescriptor, TextureViewDimension,
        },
        renderer::{RenderAdapterInfo, RenderDevice},
    },
    time::TimePlugin,
    transform::TransformPlugin,
    world_serialization::WorldSerializationPlugin,
};
use bevy_hoyo_npr::{
    AnimeCameraPreset, AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeDayNight,
    AnimeEyebrowOverlay, AnimeHairPart, AnimeHairShadowProxy, AnimeLogcLutMaterial,
    AnimeMaterialConfig, AnimeMaterialKind, AnimeOutline, AnimeOutlineSettings,
    AnimePostProcessPlugin, AnimePreset, AnimeQualityFeatures, AnimeQualityPreset,
    AnimeRenderFeatures, CharacterCloseupShadowTarget, CharacterPosmPlan, CharacterPosmRegistry,
    ContactShadowPlan, HairShadowPlan, StencilSupport, identity_logc_lut, lut_strip_size,
    lut_strip_tile_origin, set_global_render_features,
};
use offscreen::{AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, OffscreenResult};

/// Render target size shared with the committed `m4_tier_*.png` baselines.
const RENDER_SIZE: u32 = 256;
/// Background clear color used by the M4 tier baselines.
const BACKGROUND_RGB: [u8; 3] = [12, 26, 54];
/// Camera distance along +Z.
const CAMERA_DISTANCE: f32 = 3.4;
/// Directional light direction (surface towards light).
const LIGHT_DIR: [f32; 3] = [0.35, 0.5, 1.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    High,
    Medium,
    Low,
}

impl Scenario {
    const ALL: [Self; 3] = [Self::High, Self::Medium, Self::Low];

    const fn quality(self) -> AnimeQualityPreset {
        match self {
            Self::High => AnimeQualityPreset::PcHigh,
            Self::Medium => AnimeQualityPreset::MobileMedium,
            Self::Low => AnimeQualityPreset::WebLow,
        }
    }

    const fn file_name(self) -> &'static str {
        match self {
            Self::High => "m4_tier_high.png",
            Self::Medium => "m4_tier_medium.png",
            Self::Low => "m4_tier_low.png",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    fn features(self) -> AnimeQualityFeatures {
        self.quality().features()
    }

    fn render_features(self) -> AnimeRenderFeatures {
        let features = self.features();
        AnimeRenderFeatures {
            depth_edge_light: features.depth_edge_light,
            hair_shadow: features.screen_space_hair_shadow,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PassStatus {
    features: AnimeQualityFeatures,
    hair_plan: HairShadowPlan,
    contact_plan: ContactShadowPlan,
    posm_plan: CharacterPosmPlan,
    depth_prepass: bool,
    normal_prepass: bool,
    contact_shadows_component: bool,
    msaa_off: bool,
    tonemapping_linear: bool,
    logc_lut_active: bool,
    posm_registry_len: usize,
}

struct RenderOutput {
    image: CapturedImage,
    adapter: AdapterSnapshot,
    stencil_support: StencilSupport,
    passes: PassStatus,
}

fn usage() {
    println!(
        "Usage: cargo run --example quality_tiers -- [--headless] [--update-baselines]\n\
         \n\
         --headless           Render windowless offscreen (default).\n\
         --update-baselines   Write tests/baselines/m4_tier_high.png,\n\
         \x20                    m4_tier_medium.png and m4_tier_low.png instead\n\
         \x20                    of tests/output/."
    );
}

fn normalized(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / len, v[1] / len, v[2] / len]
}

fn quantize_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn build_identity_lut_image() -> Image {
    const SIZE: u32 = 16;
    const TILES_PER_ROW: u32 = 16;
    let data = identity_logc_lut(SIZE);
    let [width, height] = lut_strip_size(SIZE, TILES_PER_ROW);
    let mut bytes = vec![0u8; (width * height * 4) as usize];
    for z in 0..SIZE {
        let [origin_x, origin_y] = lut_strip_tile_origin(z, SIZE, TILES_PER_ROW);
        for y in 0..SIZE {
            for x in 0..SIZE {
                let index = ((z * SIZE + y) * SIZE + x) as usize;
                let color = data[index];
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

fn new_quality_offscreen(config: OffscreenConfig, scenario: Scenario) -> OffscreenApp {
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
    app.add_plugins(WorldSerializationPlugin);
    if !app.is_plugin_added::<AnimeCharacterPlugin>() {
        app.add_plugins(AnimeCharacterPlugin);
    }
    if !app.is_plugin_added::<AnimePostProcessPlugin>() {
        app.add_plugins(AnimePostProcessPlugin);
    }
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
    let lut_handle = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(build_identity_lut_image());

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
            enable_outline: true,
            enable_contact_shadows: true,
            enable_character_posm: true,
            enable_logc_lut: true,
            logc_lut: Some(lut_handle),
        },
        scenario.quality(),
        Transform::from_xyz(0.0, 0.22, CAMERA_DISTANCE)
            .looking_at(Vec3::new(0.0, 0.22, 0.0), Vec3::Y),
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

fn matcap_array_image() -> Image {
    const SIZE: u32 = 8;
    const LAYERS: u32 = 4;
    let layer_colors: [[u8; 4]; LAYERS as usize] = [
        [255, 255, 255, 255],
        [210, 225, 255, 255],
        [255, 230, 210, 255],
        [220, 255, 230, 255],
    ];
    let mut pixels = Vec::with_capacity((SIZE * SIZE * LAYERS * 4) as usize);
    for color in layer_colors {
        for _ in 0..SIZE * SIZE {
            pixels.extend_from_slice(&color);
        }
    }
    let mut image = Image::new(
        Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: LAYERS,
        },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..default()
    });
    image
}

fn make_anime_material(
    world: &mut World,
    base_rgb: [u8; 4],
    kind: AnimeMaterialKind,
    preset: AnimePreset,
    features: AnimeQualityFeatures,
) -> Handle<AnimeCharacterMaterial> {
    let matcap_array = if features.matcap_array && preset == AnimePreset::ZzzHybridPbr {
        Some(
            world
                .resource_mut::<Assets<Image>>()
                .add(matcap_array_image()),
        )
    } else {
        None
    };
    let mut images = world.resource_mut::<Assets<Image>>();
    let base_color = images.add(solid_image(base_rgb, TextureFormat::Rgba8UnormSrgb));
    let ramp_lut = images.add(solid_image([255, 255, 255, 255], TextureFormat::Rgba8Unorm));
    let packed_map_a = images.add(solid_image([255, 255, 0, 0], TextureFormat::Rgba8Unorm));
    let packed_map_b = images.add(solid_image([128, 128, 128, 255], TextureFormat::Rgba8Unorm));
    let config = AnimeMaterialConfig {
        material_kind: kind,
        matcap_layers: 4,
        ..Default::default()
    };
    let material = AnimeCharacterMaterial::new(
        preset,
        config,
        base_color,
        None,
        Some(packed_map_a),
        Some(packed_map_b),
        ramp_lut,
        matcap_array,
    );
    world
        .resource_mut::<Assets<AnimeCharacterMaterial>>()
        .add(material)
}

fn spawn_character(world: &mut World, x: f32, preset: AnimePreset, features: AnimeQualityFeatures) {
    let face_rgb = match preset {
        AnimePreset::GenshinClassic => [214, 176, 166, 255],
        AnimePreset::ZzzHybridPbr => [198, 174, 184, 255],
    };
    let body_rgb = match preset {
        AnimePreset::GenshinClassic => [72, 122, 196, 255],
        AnimePreset::ZzzHybridPbr => [96, 170, 132, 255],
    };
    let hair_rgb = match preset {
        AnimePreset::GenshinClassic => [196, 48, 56, 255],
        AnimePreset::ZzzHybridPbr => [52, 76, 170, 255],
    };
    let face_material =
        make_anime_material(world, face_rgb, AnimeMaterialKind::Face, preset, features);
    let body_material =
        make_anime_material(world, body_rgb, AnimeMaterialKind::Body, preset, features);
    let hair_material =
        make_anime_material(world, hair_rgb, AnimeMaterialKind::Hair, preset, features);
    let eyebrow_material = world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial {
            base_color: Color::srgb_u8(35, 35, 45),
            unlit: true,
            ..StandardMaterial::default()
        });

    let (body_mesh, head_mesh, bangs_mesh, eyebrow_mesh, proxy_mesh) = {
        let mut meshes = world.resource_mut::<Assets<Mesh>>();
        (
            meshes.add(Cuboid::new(0.62, 0.78, 0.30)),
            meshes.add(Sphere::new(0.24).mesh().uv(24, 16)),
            meshes.add(Cuboid::new(0.44, 0.12, 0.06)),
            meshes.add(quad_mesh(0.17, 0.025)),
            meshes.add(quad_mesh(0.20, 0.09)),
        )
    };

    world.spawn((
        Mesh3d(body_mesh),
        MeshMaterial3d(body_material),
        AnimeOutline,
        AnimeOutlineSettings::default(),
        Transform::from_xyz(x, -0.10, 0.0),
        Name::new(format!("Body_{}", preset.as_str())),
    ));
    world.spawn((
        Mesh3d(head_mesh),
        MeshMaterial3d(face_material),
        AnimeOutline,
        AnimeOutlineSettings::default(),
        Transform::from_xyz(x, 0.52, 0.12),
        Name::new(format!("Head_{}", preset.as_str())),
    ));
    world.spawn((
        Mesh3d(bangs_mesh),
        MeshMaterial3d(hair_material),
        AnimeHairPart,
        AnimeOutline,
        AnimeOutlineSettings::default(),
        Transform::from_xyz(x, 0.66, 0.30),
        Name::new(format!("Bangs_{}", preset.as_str())),
    ));
    // The eyebrow card sits behind the bangs in the main pass; only PcHigh's
    // independent EyebrowOverlayPass draws it through the hair.
    world.spawn((
        Mesh3d(eyebrow_mesh),
        MeshMaterial3d(eyebrow_material),
        AnimeEyebrowOverlay,
        Transform::from_xyz(x, 0.54, 0.26),
        Name::new(format!("Eyebrow_{}", preset.as_str())),
    ));
    world.spawn((
        Mesh3d(proxy_mesh),
        AnimeHairShadowProxy,
        Transform::from_xyz(x, 0.16, 0.24),
        Name::new(format!("HairShadowProxy_{}", preset.as_str())),
    ));
    world.spawn((
        CharacterCloseupShadowTarget::new(Vec3::new(x, 0.05, 0.1), Vec3::new(0.55, 0.75, 0.35)),
        Transform::IDENTITY,
        GlobalTransform::default(),
        Name::new(format!("PosmTarget_{}", preset.as_str())),
    ));
}

fn setup_scene(offscreen: &mut OffscreenApp, scenario: Scenario) {
    let features = scenario.features();
    let world = offscreen.app.world_mut();
    world.insert_resource(AnimeDayNight { weight: 0.0 });

    spawn_character(world, -0.65, AnimePreset::GenshinClassic, features);
    spawn_character(world, 0.65, AnimePreset::ZzzHybridPbr, features);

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
            shadow_maps_enabled: true,
            contact_shadows_enabled: true,
            ..default()
        },
        light_transform,
    ));
}

#[allow(clippy::type_complexity)]
fn render_scenario(scenario: Scenario) -> OffscreenResult<RenderOutput> {
    set_global_render_features(scenario.render_features());
    let mut offscreen = new_quality_offscreen(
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

    let (camera_entity, mut passes) = {
        let mut query = world.query_filtered::<(
            Entity,
            &AnimeCameraPreset,
            &HairShadowPlan,
            &ContactShadowPlan,
            &CharacterPosmPlan,
            Option<&DepthPrepass>,
            Option<&NormalPrepass>,
            Option<&ContactShadows>,
            Option<&Msaa>,
            Option<&Tonemapping>,
        ), With<Camera3d>>();
        let mut iter = query.iter(world);
        let (
            entity,
            _preset,
            hair_plan,
            contact_plan,
            posm_plan,
            depth_prepass,
            normal_prepass,
            contact_shadows,
            msaa,
            tonemapping,
        ) = iter.next().ok_or("offscreen camera missing after render")?;
        if iter.next().is_some() {
            return Err("expected a single main camera with quality plans".into());
        }
        let passes = PassStatus {
            features: scenario.features(),
            hair_plan: *hair_plan,
            contact_plan: *contact_plan,
            posm_plan: *posm_plan,
            depth_prepass: depth_prepass.is_some(),
            normal_prepass: normal_prepass.is_some(),
            contact_shadows_component: contact_shadows.is_some(),
            msaa_off: matches!(msaa, Some(Msaa::Off)),
            tonemapping_linear: matches!(tonemapping, Some(Tonemapping::Linear)),
            logc_lut_active: false,
            posm_registry_len: 0,
        };
        (entity, passes)
    };
    passes.logc_lut_active = world.get::<AnimeLogcLutMaterial>(camera_entity).is_some();
    passes.posm_registry_len = world
        .get_resource::<CharacterPosmRegistry>()
        .map(CharacterPosmRegistry::len)
        .unwrap_or(0);

    Ok(RenderOutput {
        image,
        adapter,
        stencil_support,
        passes,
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
            "[quality_tiers] scenario={} quality={} saved {} ({}x{})",
            scenario.label(),
            scenario.quality().as_str(),
            path.display(),
            output.image.width,
            output.image.height
        );
        println!(
            "[quality_tiers] scenario={} backend={} adapter={} device_type={} stencil_support={:?}",
            scenario.label(),
            output.adapter.backend,
            output.adapter.adapter,
            output.adapter.device_type,
            output.stencil_support
        );
        println!(
            "[quality_tiers] scenario={} features={:?}",
            scenario.label(),
            output.passes.features
        );
        println!(
            "[quality_tiers] scenario={} hair_plan(screen={},proxy={}) contact={} posm={} prepass(depth={},normal={}) contact_component={} msaa_off={} linear={} logc_lut={} posm_registry={}",
            scenario.label(),
            output.passes.hair_plan.screen_space_hair_shadow,
            output.passes.hair_plan.proxy_hair_shadow,
            output.passes.contact_plan.enabled,
            output.passes.posm_plan.enabled,
            output.passes.depth_prepass,
            output.passes.normal_prepass,
            output.passes.contact_shadows_component,
            output.passes.msaa_off,
            output.passes.tonemapping_linear,
            output.passes.logc_lut_active,
            output.passes.posm_registry_len,
        );
    }

    // Restore process-global render feature defaults.
    set_global_render_features(AnimeRenderFeatures::default());
    Ok(())
}
