//! PERF-01: Bevy 0.20 bindless path and non-bindless fallback regression.
//!
//! CPU tests (always run in the default gate) verify the frozen six-texture /
//! six-sampler material budget, the bindless capability/quality fallback
//! model, and the declared bindless layout attributes.
//!
//! The GPU test is ignored by default and run via `.\scripts\check.ps1 -Gpu`.
//! It renders the same dual-preset character scene twice: once with the
//! default device (bindless on devices that support the required binding
//! arrays) and once with `TEXTURE_BINDING_ARRAY | BUFFER_BINDING_ARRAY`
//! disabled through `WgpuSettings::disabled_features`, which forces Bevy's
//! non-bindless `BindGroup` layout. Both captures must match within one byte
//! per channel and log zero wgpu validation errors.

mod common;

use std::sync::{Arc, Mutex};

use bevy::{
    app::{App, PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, Assets, RenderAssetUsages},
    camera::{CameraPlugin, RenderTarget, visibility::NoFrustumCulling},
    core_pipeline::{
        CorePipelinePlugin,
        prepass::{DepthPrepass, NormalPrepass},
        tonemapping::{DebandDither, Tonemapping},
    },
    diagnostic::FrameCountPlugin,
    gizmos::GizmoPlugin,
    gltf::GltfPlugin,
    image::{ImagePlugin, ImageSampler},
    light::LightPlugin,
    log::{
        tracing::{
            self, Event as TracingEvent, Level, Subscriber,
            field::{Field, Visit},
        },
        tracing_subscriber::{self, prelude::*},
    },
    mesh::MeshPlugin,
    pbr::PbrPlugin,
    prelude::*,
    render::{
        RenderPlugin,
        render_resource::{
            BindlessSlabResourceLimit, Extent3d, TextureDimension, TextureFormat, TextureUsages,
            TextureViewDescriptor, TextureViewDimension,
        },
        renderer::{RenderAdapterInfo, RenderDevice},
        settings::{RenderCreation, WgpuFeatures, WgpuSettings},
    },
    time::TimePlugin,
    transform::TransformPlugin,
};
use bevy_hoyo_npr::{
    ANIME_BINDLESS_SHADER_DEF, AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeMaterialConfig,
    AnimeMaterialKind, AnimeOutline, AnimeOutlineSettings, AnimePreset, AnimeQualityPreset,
    BINDLESS_SAMPLER_ELEMENT_FACTOR, BINDLESS_TEXTURE_SLOTS, BindlessCapabilities, BindlessPath,
    SAMPLER_SLOT_COUNT, TEXTURE_SLOT_COUNT, anime_material_bindless_slot_count,
    anime_material_bindless_supported, anime_material_uses_bindless,
    bindless_capabilities_from_device, bindless_sampler_element_factor, bindless_shader_def,
    bindless_texture_slot_count, quality_supports_bindless, select_bindless_path,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion,
    offscreen_output_path,
};

const RENDER_SIZE: u32 = 256;
const BACKGROUND_RGB: [u8; 3] = [16, 32, 72];

// ---------------------------------------------------------------------------
// CPU tests
// ---------------------------------------------------------------------------

#[test]
fn material_slot_budget_stays_within_six_textures_and_six_samplers() {
    assert_eq!(TEXTURE_SLOT_COUNT, 6);
    assert_eq!(SAMPLER_SLOT_COUNT, 6);
    const {
        assert!(TEXTURE_SLOT_COUNT <= 6);
        assert!(SAMPLER_SLOT_COUNT <= 6);
    }
    assert_eq!(BINDLESS_TEXTURE_SLOTS, 6);
    assert_eq!(bindless_texture_slot_count(), 6);
    assert_eq!(bindless_sampler_element_factor(), 12);
    assert_eq!(BINDLESS_SAMPLER_ELEMENT_FACTOR, 12);
    assert_eq!(bindless_shader_def(), "BINDLESS");
    assert_eq!(ANIME_BINDLESS_SHADER_DEF, "BINDLESS");

    let material_source = include_str!("../src/material/anime_material.rs");
    let texture_attrs: Vec<&str> = material_source
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            trimmed.starts_with("#[texture(").then_some(trimmed)
        })
        .collect();
    let sampler_attrs: Vec<&str> = material_source
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            trimmed.starts_with("#[sampler(").then_some(trimmed)
        })
        .collect();
    assert_eq!(texture_attrs.len(), 6, "exactly six texture slots");
    assert_eq!(sampler_attrs.len(), 6, "exactly six sampler slots");
    assert_eq!(
        texture_attrs,
        vec![
            "#[texture(1)]",
            "#[texture(3)]",
            "#[texture(5)]",
            "#[texture(7)]",
            "#[texture(9)]",
            "#[texture(11, dimension = \"2d_array\")]",
        ]
    );
    assert_eq!(
        sampler_attrs,
        vec![
            "#[sampler(2)]",
            "#[sampler(4)]",
            "#[sampler(6)]",
            "#[sampler(8)]",
            "#[sampler(10)]",
            "#[sampler(12)]",
        ]
    );
    assert!(
        texture_attrs[5].contains("dimension = \"2d_array\""),
        "matcap_array must consume exactly one Texture2DArray texture slot"
    );

    // Bindless layout: index table 0..14, uniform buffer arrays at 10/11.
    assert!(material_source.contains("#[uniform(0, AnimeMaterialUniform, binding_array(10))]"));
    assert!(material_source.contains("#[uniform(13, AnimeFaceUniform, binding_array(11))]"));
    assert!(material_source.contains("#[bindless(index_table(range(0..14)))]"));
    assert_eq!(
        anime_material_bindless_slot_count(),
        Some(BindlessSlabResourceLimit::Auto),
        "AnimeCharacterMaterial must opt into Bevy's bindless path"
    );

    let shader_source = include_str!("../src/shaders/anime_material.wesl");
    assert!(shader_source.contains("struct AnimeMaterialIndices"));
    assert!(shader_source.contains("@binding(0) var<storage> anime_material_indices"));
    assert!(shader_source.contains("@binding(10) var<storage> anime_material_array"));
    assert!(shader_source.contains("@binding(11) var<storage> anime_face_uniform_array"));
    assert!(
        shader_source
            .matches("anime_material_indices[slot].")
            .count()
            >= 6,
        "bindless shader must resolve all six textures/samplers through the index table"
    );
    assert!(shader_source.contains("bindless_textures_2d_array"));
    assert!(shader_source.contains("bindless_samplers_filtering"));
}

#[test]
fn bindless_capability_and_web_low_fallback_logic() {
    let slab_limit = 64;
    let full = BindlessCapabilities {
        texture_binding_array: true,
        buffer_binding_array: true,
        max_storage_buffers_per_shader_stage: 8,
        max_binding_array_sampler_elements_per_shader_stage: BINDLESS_SAMPLER_ELEMENT_FACTOR
            * slab_limit,
    };
    assert!(full.supports_anime_material(slab_limit));
    assert_eq!(
        select_bindless_path(AnimeQualityPreset::PcHigh, full, slab_limit),
        BindlessPath::Bindless
    );
    assert_eq!(
        select_bindless_path(AnimeQualityPreset::MobileMedium, full, slab_limit),
        BindlessPath::Bindless
    );
    assert_eq!(
        select_bindless_path(AnimeQualityPreset::WebLow, full, slab_limit),
        BindlessPath::NonBindless,
        "WebLow must always use the non-bindless fallback"
    );
    assert!(quality_supports_bindless(AnimeQualityPreset::PcHigh));
    assert!(quality_supports_bindless(AnimeQualityPreset::MobileMedium));
    assert!(!quality_supports_bindless(AnimeQualityPreset::WebLow));
    assert!(BindlessPath::Bindless.is_bindless());
    assert!(!BindlessPath::NonBindless.is_bindless());

    // Every required capability is load-bearing.
    let missing_texture = BindlessCapabilities {
        texture_binding_array: false,
        ..full
    };
    assert!(!missing_texture.supports_anime_material(slab_limit));
    assert_eq!(
        select_bindless_path(AnimeQualityPreset::PcHigh, missing_texture, slab_limit),
        BindlessPath::NonBindless
    );

    let missing_buffer_array = BindlessCapabilities {
        buffer_binding_array: false,
        ..full
    };
    assert!(!missing_buffer_array.supports_anime_material(slab_limit));

    let no_storage = BindlessCapabilities {
        max_storage_buffers_per_shader_stage: 0,
        ..full
    };
    assert!(!no_storage.supports_anime_material(slab_limit));

    let too_few_sampler_elements = BindlessCapabilities {
        max_binding_array_sampler_elements_per_shader_stage: BINDLESS_SAMPLER_ELEMENT_FACTOR
            * slab_limit
            - 1,
        ..full
    };
    assert!(!too_few_sampler_elements.supports_anime_material(slab_limit));

    let zero_limit = BindlessCapabilities {
        texture_binding_array: true,
        buffer_binding_array: true,
        max_storage_buffers_per_shader_stage: 8,
        max_binding_array_sampler_elements_per_shader_stage: u32::MAX,
    };
    assert!(!zero_limit.supports_anime_material(0));
    assert!(!zero_limit.supports_anime_material(1));

    assert_eq!(
        select_bindless_path(
            AnimeQualityPreset::PcHigh,
            BindlessCapabilities::fallback(),
            slab_limit
        ),
        BindlessPath::NonBindless
    );

    // Custom limit accounting matches the derived AsBindGroup check.
    let auto_limit = BindlessSlabResourceLimit::Auto.resolve();
    assert!(auto_limit > 1);
    assert!(full.supports_anime_material(slab_limit));
    assert!(!full.supports_anime_material(auto_limit));
    let auto_caps = BindlessCapabilities {
        max_binding_array_sampler_elements_per_shader_stage: BINDLESS_SAMPLER_ELEMENT_FACTOR
            * auto_limit,
        ..full
    };
    assert!(auto_caps.supports_anime_material(auto_limit));
}

// ---------------------------------------------------------------------------
// GPU regression helpers
// ---------------------------------------------------------------------------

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

impl<S> tracing_subscriber::Layer<S> for LogCapture
where
    S: Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    fn on_event(
        &self,
        event: &TracingEvent<'_>,
        _context: tracing_subscriber::layer::Context<'_, S>,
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

fn new_bindless_offscreen(config: OffscreenConfig, force_non_bindless: bool) -> OffscreenApp {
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

    let mut wgpu_settings = WgpuSettings::default();
    if force_non_bindless {
        // Disable the exact features Bevy's derived bindless_supported check
        // requires; the material must transparently fall back to BindGroup.
        wgpu_settings.disabled_features =
            Some(WgpuFeatures::TEXTURE_BINDING_ARRAY | WgpuFeatures::BUFFER_BINDING_ARRAY);
    }
    // Keep the same backend selection for both apps unless the environment
    // explicitly overrides it; disabling features does not change adapters.
    app.add_plugins((
        TaskPoolPlugin::default(),
        FrameCountPlugin,
        TimePlugin,
        TransformPlugin,
        AssetPlugin::default(),
        RenderPlugin {
            render_creation: RenderCreation::Automatic(Box::new(wgpu_settings)),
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
    app.add_plugins((AnimeCharacterPlugin, ScheduleRunnerPlugin::run_once()));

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
        DepthPrepass,
        NormalPrepass,
        Transform::from_xyz(0.0, 0.0, config.camera_distance).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    OffscreenApp {
        app,
        target,
        config,
        adapter,
    }
}

fn solid_image(world: &mut World, rgba: [u8; 4], format: TextureFormat) -> Handle<Image> {
    let image = Image::new(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        rgba.to_vec(),
        format,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    world.resource_mut::<Assets<Image>>().add(image)
}

fn matcap_array_image(world: &mut World, layers: &[[u8; 4]]) -> Handle<Image> {
    let mut image = Image::new_uninit(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: layers.len() as u32,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Default;
    image.texture_descriptor.mip_level_count = 1;
    image.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..default()
    });
    image.data = Some(layers.iter().flatten().copied().collect());
    world.resource_mut::<Assets<Image>>().add(image)
}

fn setup_dual_preset_scene(offscreen: &mut OffscreenApp) {
    let world = offscreen.app.world_mut();

    let base_genshin = solid_image(world, [224, 180, 160, 255], TextureFormat::Rgba8UnormSrgb);
    let base_zzz = solid_image(world, [110, 170, 240, 255], TextureFormat::Rgba8UnormSrgb);
    let normal = solid_image(world, [128, 128, 255, 255], TextureFormat::Rgba8Unorm);
    let ilm = solid_image(world, [255, 230, 200, 40], TextureFormat::Rgba8Unorm);
    let mix1 = solid_image(world, [150, 200, 180, 255], TextureFormat::Rgba8Unorm);
    let face_sdf = solid_image(world, [255, 255, 255, 255], TextureFormat::Rgba8Unorm);
    let mix0 = solid_image(world, [240, 140, 255, 180], TextureFormat::Rgba8Unorm);
    let ramp = solid_image(world, [255, 245, 235, 255], TextureFormat::Rgba8Unorm);
    let matcap = matcap_array_image(
        world,
        &[
            [255, 255, 255, 255],
            [255, 200, 160, 255],
            [180, 220, 255, 255],
            [255, 160, 200, 255],
        ],
    );

    let genshin_material = {
        let config = AnimeMaterialConfig {
            material_kind: AnimeMaterialKind::Face,
            ..AnimeMaterialConfig::default()
        };
        AnimeCharacterMaterial::new(
            AnimePreset::GenshinClassic,
            config,
            base_genshin,
            Some(normal.clone()),
            Some(ilm),
            Some(face_sdf),
            ramp.clone(),
            None,
        )
    };
    let zzz_material = {
        let config = AnimeMaterialConfig {
            material_kind: AnimeMaterialKind::Metal,
            matcap_tint: [1.0, 0.9, 0.8],
            matcap_layers: 4,
            ..AnimeMaterialConfig::default()
        };
        AnimeCharacterMaterial::new(
            AnimePreset::ZzzHybridPbr,
            config,
            base_zzz,
            Some(normal),
            Some(mix1),
            Some(mix0),
            ramp,
            Some(matcap),
        )
    };
    let mut materials = world.resource_mut::<Assets<AnimeCharacterMaterial>>();
    let genshin_handle = materials.add(genshin_material);
    let zzz_handle = materials.add(zzz_material);

    let sphere = {
        let mesh: Mesh = Sphere::new(0.95).mesh().uv(32, 20);
        world.resource_mut::<Assets<Mesh>>().add(mesh)
    };

    let settings = AnimeOutlineSettings {
        width: 2.0,
        ..AnimeOutlineSettings::default()
    };
    for (x, material) in [(-1.15, genshin_handle), (1.15, zzz_handle)] {
        world.spawn((
            Mesh3d(sphere.clone()),
            MeshMaterial3d(material),
            Transform::from_xyz(x, 0.0, 0.0),
            AnimeOutline,
            settings.clone(),
            Visibility::Visible,
            NoFrustumCulling,
        ));
    }

    let light_dir = normalized([0.45, 0.55, 0.70]);
    let light_transform =
        Transform::from_xyz(light_dir[0] * 5.0, light_dir[1] * 5.0, light_dir[2] * 5.0)
            .looking_at(Vec3::ZERO, Vec3::Y);
    world.spawn((
        DirectionalLight {
            illuminance: 10_000.0,
            ..default()
        },
        light_transform,
    ));
}

fn log_and_measure_bindless(label: &str, offscreen: &OffscreenApp) -> (bool, bool, u32) {
    let device = offscreen.app.world().resource::<RenderDevice>();
    let capabilities = bindless_capabilities_from_device(device);
    let slot_limit = anime_material_bindless_slot_count();
    let resolved_limit = slot_limit.map(|limit| limit.resolve()).unwrap_or(0);
    let derived_supported = anime_material_bindless_supported(device);
    let active = anime_material_uses_bindless(device);
    let expected = slot_limit.is_some()
        && resolved_limit > 1
        && capabilities.supports_anime_material(resolved_limit);
    println!(
        "[bindless_regression] {label}: backend={} adapter={} device_type={} driver={} driver_info={}",
        offscreen.adapter.backend,
        offscreen.adapter.adapter,
        offscreen.adapter.device_type,
        offscreen.adapter.driver,
        offscreen.adapter.driver_info
    );
    println!(
        "[bindless_regression] {label}: slot_limit={slot_limit:?} resolved={resolved_limit} \
         TEXTURE_BINDING_ARRAY={} BUFFER_BINDING_ARRAY={} max_storage_buffers_per_shader_stage={} \
         max_binding_array_sampler_elements_per_shader_stage={} derived_supported={derived_supported} \
         active_bindless={active} expected_from_caps={expected}",
        capabilities.texture_binding_array,
        capabilities.buffer_binding_array,
        capabilities.max_storage_buffers_per_shader_stage,
        capabilities.max_binding_array_sampler_elements_per_shader_stage,
    );
    (active, expected, resolved_limit)
}

fn is_wgpu_validation_error(record: &str) -> bool {
    let lower = record.to_lowercase();
    if !lower.contains("wgpu") && !lower.contains("validation error") {
        return false;
    }
    lower.contains("validation") || lower.contains("error") || lower.contains("invalid")
}

fn assert_pixel_identical(a: &CapturedImage, b: &CapturedImage, label: &str) {
    assert_eq!(
        (a.width, a.height),
        (b.width, b.height),
        "{label}: capture dimensions differ"
    );
    assert_eq!(a.pixels.len(), b.pixels.len());
    let mut max_delta = 0u8;
    let mut differing_bytes = 0usize;
    for (ca, cb) in a.pixels.iter().zip(&b.pixels) {
        let delta = ca.abs_diff(*cb);
        if delta > 0 {
            differing_bytes += 1;
        }
        max_delta = max_delta.max(delta);
    }
    println!(
        "[bindless_regression] {label}: max channel delta={max_delta}, differing bytes={differing_bytes}/{}",
        a.pixels.len()
    );
    assert!(
        max_delta <= 1,
        "{label}: bindless and non-bindless captures differ by {max_delta} (tolerance <= 1)"
    );
}

fn count_non_background_pixels(image: &CapturedImage) -> usize {
    let mut count = 0usize;
    for y in 0..image.height {
        for x in 0..image.width {
            let Some(pixel) = image.pixel(x, y) else {
                continue;
            };
            if (0..3).any(|channel| pixel[channel].abs_diff(BACKGROUND_RGB[channel]) > 12) {
                count += 1;
            }
        }
    }
    count
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn bindless_and_forced_non_bindless_render_identically_without_validation_errors() {
    let capture = LogCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let config = OffscreenConfig {
        width: RENDER_SIZE,
        height: RENDER_SIZE,
        clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
        camera_distance: 5.5,
        ..default()
    };

    // 1. Default device path (bindless when the device supports it).
    let mut bindless_app = new_bindless_offscreen(config.clone(), false);
    let (bindless_active, bindless_expected, _resolved_limit) =
        log_and_measure_bindless("default", &bindless_app);
    assert_eq!(
        bindless_active, bindless_expected,
        "runtime bindless selection must match the capability model"
    );
    setup_dual_preset_scene(&mut bindless_app);
    let (bindless_image, bindless_path) = bindless_app
        .capture_and_save("bindless_regression_bindless.png")
        .expect("bindless capture failed");
    assert_eq!(
        bindless_path,
        offscreen_output_path("bindless_regression_bindless.png")
    );

    // 2. Forced non-bindless fallback path (binding array features disabled).
    let mut fallback_app = new_bindless_offscreen(config, true);
    let (fallback_active, fallback_expected, _) =
        log_and_measure_bindless("forced_non_bindless", &fallback_app);
    assert!(
        !fallback_active,
        "disabling TEXTURE_BINDING_ARRAY | BUFFER_BINDING_ARRAY must force the non-bindless path"
    );
    assert!(
        !fallback_expected,
        "forced device must not report bindless capability"
    );
    setup_dual_preset_scene(&mut fallback_app);
    let (fallback_image, fallback_path) = fallback_app
        .capture_and_save("bindless_regression_non_bindless.png")
        .expect("non-bindless capture failed");
    assert_eq!(
        fallback_path,
        offscreen_output_path("bindless_regression_non_bindless.png")
    );

    // Both presets are visible in the captured scene and match across paths.
    let bindless_foreground = count_non_background_pixels(&bindless_image);
    let fallback_foreground = count_non_background_pixels(&fallback_image);
    println!(
        "[bindless_regression] foreground pixels: bindless={bindless_foreground}, non_bindless={fallback_foreground}"
    );
    assert!(
        bindless_foreground > 2_000,
        "dual-preset character scene should cover a visible area, got {bindless_foreground} pixels"
    );
    assert_pixel_identical(&bindless_image, &fallback_image, "bindless vs non-bindless");

    // The left (Genshin) and right (ZZZ) halves must both render content, so
    // both preset specialization branches are exercised in the same scene.
    let left = PixelRegion::new(0, 0, RENDER_SIZE / 2, RENDER_SIZE);
    let right = PixelRegion::new(RENDER_SIZE / 2, 0, RENDER_SIZE / 2, RENDER_SIZE);
    for (name, image) in [
        ("bindless", &bindless_image),
        ("non_bindless", &fallback_image),
    ] {
        let left_mean = image.region_mean_rgb(left).expect("left region mean");
        let right_mean = image.region_mean_rgb(right).expect("right region mean");
        println!(
            "[bindless_regression] {name}: left(Genshin) mean={left_mean:?}, right(ZZZ) mean={right_mean:?}"
        );
        assert!(
            (0..3).any(|c| (left_mean[c] - f32::from(BACKGROUND_RGB[c])).abs() > 5.0),
            "{name}: GenshinClassic half must contain character pixels"
        );
        assert!(
            (0..3).any(|c| (right_mean[c] - f32::from(BACKGROUND_RGB[c])).abs() > 5.0),
            "{name}: ZzzHybridPbr half must contain character pixels"
        );
    }

    // Assert zero wgpu validation / bind group errors in either app.
    let records = capture.0.lock().expect("log capture mutex");
    let wgpu_errors: Vec<&String> = records
        .iter()
        .filter(|record| is_wgpu_validation_error(record))
        .collect();
    assert!(
        wgpu_errors.is_empty(),
        "expected zero wgpu validation / bind group errors, got: {wgpu_errors:#?}"
    );
}

// Ensure the deterministic color space conversion helpers used by the scene
// remain covered on CPU without needing a GPU.
#[test]
fn bindless_fixture_background_expectations_are_stable() {
    let background_pixel = [BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2], 255];
    let image = CapturedImage {
        width: 2,
        height: 2,
        pixels: background_pixel.repeat(4),
    };
    let non_bg = CapturedImage {
        width: 2,
        height: 2,
        pixels: vec![250u8; 16],
    };
    assert_eq!(count_non_background_pixels(&image), 0);
    assert!(count_non_background_pixels(&non_bg) > 0);
}
