//! Three-tier quality grade matrix and GPU baseline regression tests
//! (`PERF-02`).
//!
//! The CPU tests validate [`AnimeQualityPreset::features`] and
//! [`AnimeQualityFeatures::effective_with`] row-by-row against
//! `docs/architecture.md` §6.2 and cross-check the existing subsystem quality
//! gates. The GPU test is ignored by the default CPU gate; run it with
//! `.\scripts\check.ps1 -Gpu`. It renders the same dual-preset character scene
//! under `PcHigh`, `MobileMedium` and `WebLow`, writes the captured images to
//! `tests/output/`, compares region means against the committed 256x256
//! baselines in `tests/baselines/m4_tier_{high,medium,low}.png`, asserts each
//! tier's runtime plans, verifies the three renders are visibly distinct, and
//! asserts zero wgpu validation errors.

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
    lut_strip_tile_origin, quality_capabilities, quality_supports_bindless,
    quality_supports_character_posm, quality_supports_contact_shadows,
    quality_supports_hair_shadow_proxy, set_global_render_features,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, OffscreenResult, PixelRegion,
    load_png, offscreen_output_path,
};

const RENDER_SIZE: u32 = 256;
const BACKGROUND_RGB: [u8; 3] = [12, 26, 54];
const CAMERA_DISTANCE: f32 = 3.4;
const LIGHT_DIR: [f32; 3] = [0.35, 0.5, 1.0];

/// Region means must stay within this many sRGB byte units of the baseline.
const BASELINE_TOLERANCE: f32 = 12.0;

const BACKGROUND_REGION: PixelRegion = PixelRegion::new(8, 8, 32, 32);
const LEFT_FACE_REGION: PixelRegion = PixelRegion::new(48, 72, 36, 26);
const RIGHT_FACE_REGION: PixelRegion = PixelRegion::new(172, 72, 36, 26);
const LEFT_BODY_REGION: PixelRegion = PixelRegion::new(48, 150, 40, 36);
const RIGHT_BODY_REGION: PixelRegion = PixelRegion::new(168, 150, 40, 36);
const CENTER_REGION: PixelRegion = PixelRegion::new(112, 112, 32, 28);

const REGIONS: [(&str, PixelRegion); 6] = [
    ("background", BACKGROUND_REGION),
    ("left_face", LEFT_FACE_REGION),
    ("right_face", RIGHT_FACE_REGION),
    ("left_body", LEFT_BODY_REGION),
    ("right_body", RIGHT_BODY_REGION),
    ("center", CENTER_REGION),
];

const ALL_QUALITIES: [AnimeQualityPreset; 3] = [
    AnimeQualityPreset::PcHigh,
    AnimeQualityPreset::MobileMedium,
    AnimeQualityPreset::WebLow,
];

// ---------------------------------------------------------------------------
// CPU policy matrix tests
// ---------------------------------------------------------------------------

#[test]
fn quality_feature_matrix_matches_architecture_section_6_2() {
    let high = AnimeQualityPreset::PcHigh.features();
    assert_eq!(
        high,
        AnimeQualityFeatures {
            msaa_off: true,
            tonemapping_linear: true,
            depth_prepass: true,
            normal_prepass: true,
            depth_edge_light: true,
            hair_mask_pass: true,
            screen_space_hair_shadow: true,
            hair_shadow_proxy: true,
            eyebrow_overlay: true,
            contact_shadows: true,
            character_posm: true,
            logc_lut: true,
            outline: true,
            outline_full_fov: true,
            matcap_array: true,
            bindless: true,
            dual_preset: true,
        },
        "PcHigh must enable every §6.2 row"
    );

    let medium = AnimeQualityPreset::MobileMedium.features();
    assert_eq!(
        medium,
        AnimeQualityFeatures {
            msaa_off: true,
            tonemapping_linear: true,
            depth_prepass: true,
            normal_prepass: true,
            depth_edge_light: true,
            hair_mask_pass: false,
            screen_space_hair_shadow: false,
            hair_shadow_proxy: true,
            eyebrow_overlay: false,
            contact_shadows: true,
            character_posm: false,
            logc_lut: true,
            outline: true,
            outline_full_fov: true,
            matcap_array: true,
            bindless: true,
            dual_preset: true,
        },
        "MobileMedium keeps prepass, edge light, proxy hair shadow, contact shadows, \
         LogC LUT, full outline, MatCap and bindless"
    );

    let low = AnimeQualityPreset::WebLow.features();
    assert_eq!(
        low,
        AnimeQualityFeatures {
            msaa_off: true,
            tonemapping_linear: true,
            depth_prepass: false,
            normal_prepass: false,
            depth_edge_light: false,
            hair_mask_pass: false,
            screen_space_hair_shadow: false,
            hair_shadow_proxy: false,
            eyebrow_overlay: false,
            contact_shadows: false,
            character_posm: false,
            logc_lut: false,
            outline: true,
            outline_full_fov: false,
            matcap_array: false,
            bindless: false,
            dual_preset: true,
        },
        "WebLow keeps only basic outline and dual-preset main material"
    );

    // Msaa::Off / Tonemapping::Linear / dual preset are invariant across tiers.
    for quality in ALL_QUALITIES {
        let features = quality.features();
        assert!(features.msaa_off);
        assert!(features.tonemapping_linear);
        assert!(features.dual_preset);
        assert!(features.outline);
    }
}

#[test]
fn quality_helper_methods_and_subsystems_agree_with_feature_matrix() {
    for quality in ALL_QUALITIES {
        let features = quality.features();
        assert_eq!(quality.supports_prepass(), features.depth_prepass);
        assert_eq!(
            quality.supports_depth_edge_light(),
            features.depth_edge_light
        );
        assert_eq!(
            quality.supports_hair_shadow(),
            features.screen_space_hair_shadow
        );
        assert_eq!(quality.supports_hair_mask_pass(), features.hair_mask_pass);
        assert_eq!(
            quality.supports_hair_shadow_proxy(),
            features.hair_shadow_proxy
        );
        assert_eq!(quality.supports_eyebrow_overlay(), features.eyebrow_overlay);
        assert_eq!(quality.supports_outline(), features.outline);
        assert_eq!(quality.supports_full_outline(), features.outline_full_fov);
        assert_eq!(quality.supports_contact_shadows(), features.contact_shadows);
        assert_eq!(quality.supports_character_posm(), features.character_posm);
        assert_eq!(quality.supports_logc_lut(), features.logc_lut);
        assert_eq!(quality.supports_matcap_array(), features.matcap_array);
        assert_eq!(quality.supports_bindless(), features.bindless);
        assert_eq!(quality.supports_dual_preset(), features.dual_preset);

        let caps = quality_capabilities(quality);
        assert_eq!(caps.depth_prepass, features.depth_prepass);
        assert_eq!(caps.normal_prepass, features.normal_prepass);
        assert_eq!(caps.depth_edge_light, features.depth_edge_light);
        assert_eq!(caps.hair_shadow, features.screen_space_hair_shadow);
        assert_eq!(caps.eyebrow_overlay, features.eyebrow_overlay);
        assert_eq!(caps.outline, features.outline);
        assert_eq!(caps.contact_shadows, features.contact_shadows);
        assert_eq!(caps.character_posm, features.character_posm);
        assert_eq!(caps.logc_lut, features.logc_lut);

        assert_eq!(
            quality_supports_hair_shadow_proxy(quality),
            features.hair_shadow_proxy
        );
        assert_eq!(
            quality_supports_contact_shadows(quality),
            features.contact_shadows
        );
        assert_eq!(
            quality_supports_character_posm(quality),
            features.character_posm
        );
        assert_eq!(quality_supports_bindless(quality), features.bindless);
    }
}

#[test]
fn camera_preset_intersection_only_disables_and_preserves_medium_proxy() {
    // Default camera preset keeps every grade capability unchanged.
    for quality in ALL_QUALITIES {
        let features = quality.features();
        assert_eq!(
            features.effective_with(&AnimeCameraPreset::default()),
            features
        );
        assert_eq!(
            quality.effective_with(&AnimeCameraPreset::default()),
            features
        );
    }

    // Camera switches can only turn features off, never on beyond the grade.
    let all_off = AnimeCameraPreset {
        enable_depth_edge_light: false,
        enable_hair_shadow: false,
        enable_eyebrow_overlay: false,
        enable_outline: false,
        enable_contact_shadows: false,
        enable_character_posm: false,
        enable_logc_lut: false,
        logc_lut: None,
    };
    for quality in ALL_QUALITIES {
        let features = quality.features();
        let effective = features.effective_with(&all_off);
        assert!(!effective.depth_edge_light);
        assert!(!effective.hair_mask_pass);
        assert!(!effective.screen_space_hair_shadow);
        assert!(!effective.hair_shadow_proxy);
        assert!(!effective.eyebrow_overlay);
        assert!(!effective.outline);
        assert!(!effective.outline_full_fov);
        assert!(!effective.contact_shadows);
        assert!(!effective.character_posm);
        assert!(!effective.logc_lut);
        // Camera booleans do not touch camera-agnostic rows.
        assert_eq!(effective.msaa_off, features.msaa_off);
        assert_eq!(effective.tonemapping_linear, features.tonemapping_linear);
        assert_eq!(effective.depth_prepass, features.depth_prepass);
        assert_eq!(effective.normal_prepass, features.normal_prepass);
        assert_eq!(effective.matcap_array, features.matcap_array);
        assert_eq!(effective.bindless, features.bindless);
        assert_eq!(effective.dual_preset, features.dual_preset);
    }

    // MobileMedium keeps the master hair-shadow switch for the proxy pass,
    // but still cannot enable the screen-space mask or eyebrow/POSM.
    let medium = AnimeQualityPreset::MobileMedium.effective_with(&AnimeCameraPreset::default());
    assert!(!medium.screen_space_hair_shadow);
    assert!(!medium.hair_mask_pass);
    assert!(medium.hair_shadow_proxy);
    assert!(!medium.eyebrow_overlay);
    assert!(!medium.character_posm);
    assert!(medium.logc_lut);
    let medium_proxy_off = AnimeQualityPreset::MobileMedium.effective_with(&AnimeCameraPreset {
        enable_hair_shadow: false,
        ..Default::default()
    });
    assert!(!medium_proxy_off.hair_shadow_proxy);

    // WebLow remains off even when the camera preset enables every switch.
    let web_low = AnimeQualityPreset::WebLow.effective_with(&AnimeCameraPreset {
        enable_depth_edge_light: true,
        enable_hair_shadow: true,
        enable_eyebrow_overlay: true,
        enable_outline: true,
        enable_contact_shadows: true,
        enable_character_posm: true,
        enable_logc_lut: true,
        logc_lut: None,
    });
    assert!(!web_low.depth_edge_light);
    assert!(!web_low.hair_mask_pass);
    assert!(!web_low.screen_space_hair_shadow);
    assert!(!web_low.hair_shadow_proxy);
    assert!(!web_low.eyebrow_overlay);
    assert!(!web_low.contact_shadows);
    assert!(!web_low.character_posm);
    assert!(!web_low.logc_lut);
    assert!(web_low.outline);
    assert!(!web_low.outline_full_fov);

    // Camera quality component overrides the global resource and serializes
    // through the frozen canonical strings.
    for quality in ALL_QUALITIES {
        assert_eq!(AnimeQualityPreset::parse(quality.as_str()), Some(quality));
    }
}

// ---------------------------------------------------------------------------
// GPU offscreen baseline test
// ---------------------------------------------------------------------------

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
    println!(
        "[quality_tiers] scenario={} wgpu backend={} adapter={} device_type={} driver={}",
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
        stencil_support,
        passes,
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

fn is_wgpu_validation_error(record: &str) -> bool {
    let lower = record.to_lowercase();
    if !lower.contains("wgpu") && !lower.contains("validation error") {
        return false;
    }
    lower.contains("validation") || lower.contains("error") || lower.contains("invalid")
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn quality_tiers_gpu_offscreen_matches_baselines_and_degrades_by_tier() {
    let capture = LogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(capture.clone());
    let _ = tracing::subscriber::set_global_default(subscriber);

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut rendered: Vec<(Scenario, RenderOutput)> = Vec::new();

    for scenario in Scenario::ALL {
        let output = render_scenario(scenario).unwrap_or_else(|err| {
            let records = capture.0.lock().expect("log capture mutex");
            panic!("quality_tiers render failed for {scenario:?}: {err}\nlogs: {records:#?}");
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
            "missing baseline PNG {}; regenerate with `cargo run --example quality_tiers -- --update-baselines`",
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
            "[quality_tiers] {file_name} captured: {}",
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
        // PcHigh/MobileMedium run the LogC LUT post-process, which transforms
        // the HDR clear color; WebLow does not schedule the pass, so its
        // background must match the raw clear color.
        if !scenario.quality().supports_logc_lut() {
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
    }

    // Runtime quality/switch plan assertions per tier.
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
    assert_eq!(high.passes.posm_registry_len, 2);
    assert!(high.passes.depth_prepass && high.passes.normal_prepass);
    assert!(high.passes.contact_shadows_component);
    assert!(high.passes.msaa_off && high.passes.tonemapping_linear);
    assert!(high.passes.logc_lut_active);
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
    assert!(medium.passes.msaa_off && medium.passes.tonemapping_linear);
    assert!(medium.passes.logc_lut_active);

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
    assert!(low.passes.msaa_off && low.passes.tonemapping_linear);
    assert!(!low.passes.logc_lut_active);

    // The three quality tiers must be visually distinct.
    let (high_image, medium_image, low_image) = (&high.image, &medium.image, &low.image);
    let high_medium = count_changed_pixels(high_image, medium_image, 8);
    let medium_low = count_changed_pixels(medium_image, low_image, 8);
    let high_low = count_changed_pixels(high_image, low_image, 8);
    println!(
        "[quality_tiers] changed_pixels high_vs_medium={high_medium} \
         medium_vs_low={medium_low} high_vs_low={high_low}"
    );
    assert!(
        high_medium >= 100,
        "PcHigh and MobileMedium renders must differ on at least 100 pixels, got {high_medium}"
    );
    assert!(
        medium_low >= 150,
        "MobileMedium and WebLow renders must differ on at least 150 pixels, got {medium_low}"
    );
    assert!(
        high_low >= 200,
        "PcHigh and WebLow renders must differ on at least 200 pixels, got {high_low}"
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
