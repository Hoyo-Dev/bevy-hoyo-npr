//! M1 dual-preset offscreen pixel baseline regression test (MAT-08).
//!
//! Ignored by the default CPU gate; run with `.\scripts\check.ps1 -Gpu`.
//! Renders the Golden fixture character with `AnimePreset::GenshinClassic` and
//! `AnimePreset::ZzzHybridPbr` in windowless offscreen apps, writes captures to
//! the git-ignored `tests/output/` directory, and compares region pixel means
//! (background, face, body, hair, metal) against the committed 256x256
//! baselines in `tests/baselines/`. It also asserts that the two presets are
//! visually distinct, that all eight Golden manifest materials pass runtime
//! texture diagnostics with zero errors, and that no wgpu validation error is
//! logged.

mod common;

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use bevy::{
    app::{App, PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, AssetServer, Assets, Handle, LoadState, RenderAssetUsages},
    camera::{CameraPlugin, RenderTarget},
    core_pipeline::{
        CorePipelinePlugin,
        prepass::{DepthPrepass, NormalPrepass},
        tonemapping::{DebandDither, Tonemapping},
    },
    diagnostic::FrameCountPlugin,
    gizmos::GizmoPlugin,
    gltf::{Gltf, GltfMaterialName, GltfPlugin},
    image::ImagePlugin,
    light::LightPlugin,
    log::tracing::{
        self, Event as TracingEvent, Level, Subscriber,
        field::{Field, Visit},
    },
    log::tracing_subscriber::prelude::*,
    mesh::MeshPlugin,
    pbr::PbrPlugin,
    prelude::*,
    render::{
        RenderPlugin,
        render_resource::{
            Extent3d, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor,
            TextureViewDimension,
        },
        renderer::RenderAdapterInfo,
    },
    time::TimePlugin,
    transform::TransformPlugin,
    world_serialization::{WorldAssetRoot, WorldSerializationPlugin},
};
use bevy_hoyo_npr::{
    AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeDayNight, AnimeHeadBoneTag, AnimePreset,
    GoldenManifest, HeadDirectionTracker, MaterialConversionResult, MaterialTextures, SlotAssetRef,
    TextureValidationOptions, convert_gltf_materials, parse_gltf_document,
    validate_material_textures,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, OffscreenResult, PixelRegion,
    load_png, offscreen_output_path,
};

const RENDER_SIZE: u32 = 256;
const BACKGROUND_RGB: [u8; 3] = [20, 60, 120];
const CAMERA_CENTER_Y: f32 = 1.09375;
const CAMERA_DISTANCE: f32 = 5.0;
const LIGHT_DIR: [f32; 3] = [0.95, 0.0, 0.30];

const MANIFEST_ASSET: &str = "assets/fixtures/golden/manifest.json";
const CHARACTER_GLTF_ASSET: &str = "assets/fixtures/golden/meshes/character.gltf";
const GOLDEN_GLTF_ASSET_PATH: &str = "fixtures/golden/meshes/character.gltf";

/// Region means must stay within this many sRGB byte units of the baseline.
const BASELINE_TOLERANCE: f32 = 10.0;

const BACKGROUND_REGION: PixelRegion = PixelRegion::new(8, 8, 40, 40);
const FACE_REGION: PixelRegion = PixelRegion::new(120, 94, 16, 18);
const BODY_REGION: PixelRegion = PixelRegion::new(80, 145, 70, 35);
const HAIR_REGION: PixelRegion = PixelRegion::new(118, 62, 20, 14);
const METAL_REGION: PixelRegion = PixelRegion::new(175, 150, 10, 30);

const REGIONS: [(&str, PixelRegion); 5] = [
    ("background", BACKGROUND_REGION),
    ("face", FACE_REGION),
    ("body", BODY_REGION),
    ("hair", HAIR_REGION),
    ("metal", METAL_REGION),
];

const OBJECT_REGIONS: [(&str, PixelRegion); 4] = [
    ("face", FACE_REGION),
    ("body", BODY_REGION),
    ("hair", HAIR_REGION),
    ("metal", METAL_REGION),
];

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

fn register_scene_types(app: &mut App) {
    app.register_type::<Name>()
        .register_type::<Transform>()
        .register_type::<GlobalTransform>()
        .register_type::<Visibility>()
        .register_type::<InheritedVisibility>()
        .register_type::<ViewVisibility>()
        .register_type::<ChildOf>()
        .register_type::<Children>()
        .register_type::<Mesh3d>()
        .register_type::<MeshMaterial3d<StandardMaterial>>()
        .register_type::<bevy::mesh::skinning::SkinnedMesh>()
        .register_type::<bevy::mesh::morph::MorphWeights>()
        .register_type::<bevy::mesh::morph::MeshMorphWeights>()
        .register_type::<bevy::gltf::GltfExtras>()
        .register_type::<bevy::gltf::GltfMaterialExtras>()
        .register_type::<bevy::gltf::GltfMeshExtras>()
        .register_type::<bevy::gltf::GltfSceneExtras>()
        .register_type::<bevy::gltf::GltfMaterialName>()
        .register_type::<bevy::gltf::GltfMeshName>()
        .register_type::<Handle<Mesh>>()
        .register_type::<Handle<StandardMaterial>>()
        .register_type::<Handle<Image>>();
}

fn new_dual_preset_offscreen(config: OffscreenConfig) -> OffscreenApp {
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
    register_scene_types(&mut app);

    let info = app.world().resource::<RenderAdapterInfo>();
    let adapter = AdapterSnapshot {
        backend: info.backend.to_string(),
        adapter: info.name.clone(),
        device_type: format!("{:?}", info.device_type),
        driver: info.driver.clone(),
        driver_info: info.driver_info.clone(),
    };
    println!(
        "[dual_preset_baseline] wgpu backend={} adapter={} device_type={} driver={}",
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
        DepthPrepass,
        NormalPrepass,
        Transform::from_xyz(0.0, CAMERA_CENTER_Y, CAMERA_DISTANCE)
            .looking_at(Vec3::new(0.0, CAMERA_CENTER_Y, 0.0), Vec3::Y),
    ));

    OffscreenApp {
        app,
        target,
        config,
        adapter,
    }
}

fn load_golden_slot_handles(
    offscreen: &mut OffscreenApp,
    manifest: &GoldenManifest,
) -> OffscreenResult<HashMap<String, Handle<Image>>> {
    let asset_server = offscreen.app.world().resource::<AssetServer>().clone();
    let mut texture_handles = Vec::with_capacity(manifest.textures.len());
    for texture in &manifest.textures {
        let path = format!("fixtures/golden/{}", texture.path);
        let handle = asset_server.load::<Image>(path);
        texture_handles.push((texture.id.clone(), handle));
    }

    let mut all_loaded = false;
    for _ in 0..600 {
        let server = offscreen.app.world().resource::<AssetServer>();
        let mut pending = false;
        for (id, handle) in &texture_handles {
            match server.load_state(handle.id()) {
                LoadState::Loaded => {}
                LoadState::Failed(error) => {
                    return Err(format!("golden texture `{id}` failed to load: {error}").into());
                }
                LoadState::NotLoaded | LoadState::Loading => {
                    pending = true;
                    break;
                }
            }
        }
        if !pending {
            all_loaded = true;
            break;
        }
        offscreen.render_frames(1);
    }
    if !all_loaded {
        return Err("timed out waiting for golden textures to load".into());
    }

    let mut slot_handles: HashMap<String, Handle<Image>> = texture_handles
        .iter()
        .map(|(id, handle)| (id.clone(), handle.clone()))
        .collect();

    for array in &manifest.matcap_arrays {
        let array_image = {
            let images = offscreen.app.world().resource::<Assets<Image>>();
            let layer_images: Vec<&Image> = array
                .layers
                .iter()
                .map(|layer_id| -> OffscreenResult<&Image> {
                    let handle = slot_handles
                        .get(layer_id)
                        .ok_or_else(|| format!("missing matcap layer handle `{layer_id}`"))?;
                    let image = images
                        .get(handle)
                        .ok_or_else(|| format!("missing loaded matcap layer image `{layer_id}`"))?;
                    Ok(image)
                })
                .collect::<OffscreenResult<Vec<_>>>()?;
            let first = layer_images[0];
            let mut image = Image::new_uninit(
                Extent3d {
                    width: array.width,
                    height: array.height,
                    depth_or_array_layers: layer_images.len() as u32,
                },
                TextureDimension::D2,
                TextureFormat::Rgba8Unorm,
                RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
            );
            image.sampler = first.sampler.clone();
            image.texture_descriptor.mip_level_count = 1;
            image.texture_view_descriptor = Some(TextureViewDescriptor {
                dimension: Some(TextureViewDimension::D2Array),
                ..default()
            });
            let mut data = Vec::new();
            for layer in &layer_images {
                let bytes = layer.data.as_ref().ok_or_else(|| {
                    format!("matcap array `{}` layer has no pixel data", array.id)
                })?;
                data.extend_from_slice(bytes);
            }
            image.data = Some(data);
            image
        };
        let handle = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(array_image);
        slot_handles.insert(array.id.clone(), handle);
    }

    Ok(slot_handles)
}

/// Validates all converted Golden materials against the loaded runtime images
/// and asserts zero diagnostics for the untouched fixture assets.
fn validate_golden_materials(offscreen: &OffscreenApp, conversion: &MaterialConversionResult) {
    let images = offscreen.app.world().resource::<Assets<Image>>();
    let material_image = |handle: &Option<Handle<Image>>| -> Option<&Image> {
        handle.as_ref().and_then(|handle| images.get(handle))
    };
    for converted in &conversion.materials {
        let material = &converted.material;
        let textures = MaterialTextures {
            base_color: images.get(&material.base_color),
            normal: material_image(&material.normal),
            packed_map_a: material_image(&material.packed_map_a),
            packed_map_b: material_image(&material.packed_map_b),
            ramp_lut: images.get(&material.ramp_lut),
            matcap_array: material_image(&material.matcap_array),
        };
        let diagnostics = validate_material_textures(
            material.preset,
            &material.config,
            &textures,
            MANIFEST_ASSET,
            Some(&converted.id),
            TextureValidationOptions::default(),
        );
        assert!(
            diagnostics.is_empty(),
            "golden material `{}` must validate with zero texture diagnostics: {diagnostics:#?}",
            converted.id
        );
    }
}

fn setup_scene(
    offscreen: &mut OffscreenApp,
    preset: AnimePreset,
    golden_root: &Path,
) -> OffscreenResult<MaterialConversionResult> {
    let manifest_text = fs::read_to_string(golden_root.join("manifest.json"))?;
    let manifest = GoldenManifest::parse(&manifest_text, MANIFEST_ASSET)
        .map_err(|diagnostics| format!("manifest parse failed: {diagnostics:#?}"))?;
    let gltf_text = fs::read_to_string(golden_root.join("meshes/character.gltf"))?;
    let gltf_document = parse_gltf_document(&gltf_text, CHARACTER_GLTF_ASSET)
        .map_err(|diagnostics| format!("character.gltf parse failed: {diagnostics:#?}"))?;

    let slot_handles = load_golden_slot_handles(offscreen, &manifest)?;
    let conversion = convert_gltf_materials(
        &gltf_document,
        Some(&manifest),
        MANIFEST_ASSET,
        |asset: &SlotAssetRef| slot_handles.get(&asset.id).cloned().unwrap_or_default(),
    );
    assert!(
        conversion.is_clean(),
        "golden conversion produced diagnostics: {:#?}",
        conversion.diagnostics
    );
    assert_eq!(
        conversion.materials.len(),
        8,
        "golden manifest must convert into 8 dual-preset materials"
    );
    validate_golden_materials(offscreen, &conversion);

    let mut material_handles: HashMap<(AnimePreset, String), Handle<AnimeCharacterMaterial>> =
        HashMap::new();
    {
        let mut materials = offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<AnimeCharacterMaterial>>();
        for converted in &conversion.materials {
            let handle = materials.add(converted.material.clone());
            material_handles.insert(
                (converted.material.preset, converted.source_material.clone()),
                handle,
            );
        }
    }

    let asset_server = offscreen.app.world().resource::<AssetServer>().clone();
    let gltf_handle: Handle<Gltf> = asset_server.load(GOLDEN_GLTF_ASSET_PATH);
    let mut gltf_loaded = false;
    for _ in 0..600 {
        match asset_server.load_state(gltf_handle.id()) {
            LoadState::Loaded => {
                gltf_loaded = true;
                break;
            }
            LoadState::Failed(error) => {
                return Err(format!("character.gltf failed to load: {error}").into());
            }
            _ => offscreen.render_frames(1),
        }
    }
    if !gltf_loaded {
        return Err("timed out waiting for character.gltf to load".into());
    }
    let scene_handle = {
        let gltf_assets = offscreen.app.world().resource::<Assets<Gltf>>();
        let gltf = gltf_assets
            .get(&gltf_handle)
            .ok_or("loaded Gltf asset missing from Assets<Gltf>")?;
        gltf.default_scene
            .clone()
            .ok_or("character.gltf must define a default scene")?
    };
    offscreen
        .app
        .world_mut()
        .spawn(WorldAssetRoot(scene_handle));

    let mut scene_spawned = false;
    for _ in 0..120 {
        offscreen.render_frames(1);
        let world = offscreen.app.world_mut();
        let mut query = world.query::<&Name>();
        let mut has_root = false;
        let mut has_head = false;
        for name in query.iter(world) {
            match name.as_str() {
                "GoldenCharacter" => has_root = true,
                "Head" => has_head = true,
                _ => {}
            }
        }
        if has_root && has_head {
            scene_spawned = true;
            break;
        }
    }
    assert!(
        scene_spawned,
        "timed out waiting for character.gltf scene to spawn"
    );

    let world = offscreen.app.world_mut();
    let replacements: Vec<(Entity, String)> = {
        let mut query = world.query::<(Entity, &GltfMaterialName)>();
        query
            .iter(world)
            .map(|(entity, material)| (entity, material.0.clone()))
            .collect()
    };
    assert_eq!(
        replacements.len(),
        4,
        "expected 4 glTF primitives on the Golden character"
    );
    for (entity, source_material) in replacements {
        let handle = material_handles
            .get(&(preset, source_material.clone()))
            .unwrap_or_else(|| {
                panic!("no converted material for preset {preset:?} / `{source_material}`")
            })
            .clone();
        let mut entity_mut = world.entity_mut(entity);
        entity_mut.remove::<MeshMaterial3d<StandardMaterial>>();
        entity_mut.insert(MeshMaterial3d(handle));
    }

    let (root_entity, head_entity) = {
        let mut query = world.query::<(Entity, &Name)>();
        let mut root = None;
        let mut head = None;
        for (entity, name) in query.iter(world) {
            match name.as_str() {
                "GoldenCharacter" => root = Some(entity),
                "Head" => head = Some(entity),
                _ => {}
            }
        }
        (root, head)
    };
    let root_entity = root_entity.expect("spawned Golden character root entity");
    let head_entity = head_entity.expect("spawned Golden character Head node");
    world.entity_mut(head_entity).insert(AnimeHeadBoneTag);
    world.entity_mut(root_entity).insert(HeadDirectionTracker {
        head_bone: head_entity,
    });
    world.insert_resource(AnimeDayNight { weight: 0.0 });

    let light_dir = normalized(LIGHT_DIR);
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

    Ok(conversion)
}

fn region_means(image: &CapturedImage) -> HashMap<&'static str, [f32; 3]> {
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

fn is_wgpu_validation_error(record: &str) -> bool {
    let lower = record.to_lowercase();
    if !lower.contains("wgpu") && !lower.contains("validation error") {
        return false;
    }
    lower.contains("validation") || lower.contains("error") || lower.contains("invalid")
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn dual_preset_offscreen_matches_baselines_and_golden_diagnostics_are_clean() {
    let capture = LogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(capture.clone());
    let _ = tracing::subscriber::set_global_default(subscriber);

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let golden_root = repo_root.join("assets/fixtures/golden");

    let renders = [
        (AnimePreset::GenshinClassic, "m1_genshin.png"),
        (AnimePreset::ZzzHybridPbr, "m1_zzz.png"),
    ];
    let mut rendered: Vec<(AnimePreset, CapturedImage)> = Vec::new();
    for (preset, file_name) in renders {
        let mut offscreen = new_dual_preset_offscreen(OffscreenConfig {
            width: RENDER_SIZE,
            height: RENDER_SIZE,
            clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
            camera_distance: CAMERA_DISTANCE,
            ..default()
        });
        let conversion = setup_scene(&mut offscreen, preset, &golden_root)
            .unwrap_or_else(|err| panic!("dual_preset scene setup failed for {preset:?}: {err}"));
        let preset_materials = conversion
            .materials
            .iter()
            .filter(|entry| entry.material.preset == preset)
            .count();
        assert_eq!(
            preset_materials, 4,
            "{preset:?} must convert the four Golden part materials"
        );

        let image = offscreen
            .capture()
            .unwrap_or_else(|err| panic!("offscreen capture failed for {preset:?}: {err}"));
        assert_eq!((image.width, image.height), (RENDER_SIZE, RENDER_SIZE));
        let output_path = offscreen_output_path(file_name);
        image
            .save_png(&output_path)
            .unwrap_or_else(|err| panic!("failed to save {}: {err}", output_path.display()));
        rendered.push((preset, image));
    }

    // Compare every region against the committed baseline PNGs.
    for (index, (_preset, file_name)) in renders.iter().enumerate() {
        let captured = &rendered[index].1;
        let baseline_path = repo_root.join("tests/baselines").join(file_name);
        assert!(
            baseline_path.is_file(),
            "missing baseline PNG {}; regenerate with `cargo run --example dual_preset -- --update-baselines`",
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
        let baseline = load_png(&baseline_path).unwrap_or_else(|err| {
            panic!("failed to load baseline {}: {err}", baseline_path.display())
        });
        assert_eq!(
            (baseline.width, baseline.height),
            (RENDER_SIZE, RENDER_SIZE)
        );

        let captured_means = region_means(captured);
        let baseline_means = region_means(&baseline);
        println!(
            "[dual_preset_baseline] {file_name} captured: {}",
            REGIONS
                .iter()
                .map(|(label, _)| format!("{label}={}", format_mean(captured_means[label])))
                .collect::<Vec<_>>()
                .join(", ")
        );
        for (label, _) in REGIONS {
            let captured_mean = captured_means[label];
            let baseline_mean = baseline_means[label];
            for channel in 0..3 {
                let delta = (captured_mean[channel] - baseline_mean[channel]).abs();
                assert!(
                    delta <= BASELINE_TOLERANCE,
                    "{file_name} region `{label}` channel {channel} differs from baseline: \
                     captured {} vs baseline {} (delta {delta:.2} > tolerance {BASELINE_TOLERANCE})",
                    format_mean(captured_mean),
                    format_mean(baseline_mean)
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

    // The two presets must be visually distinguishable in the character regions.
    let genshin_means = region_means(&rendered[0].1);
    let zzz_means = region_means(&rendered[1].1);
    let mut max_delta = 0.0_f32;
    let mut differing_regions = 0usize;
    for (label, _) in OBJECT_REGIONS {
        let a = genshin_means[label];
        let b = zzz_means[label];
        let delta = (0..3)
            .map(|channel| (a[channel] - b[channel]).abs())
            .fold(0.0_f32, f32::max);
        println!(
            "[dual_preset_baseline] preset delta {label}: max channel delta {delta:.2} \
             (genshin={}, zzz={})",
            format_mean(a),
            format_mean(b)
        );
        max_delta = max_delta.max(delta);
        if delta >= 8.0 {
            differing_regions += 1;
        }
    }
    assert!(
        max_delta >= 10.0,
        "GenshinClassic and ZzzHybridPbr must be visually distinguishable (max delta {max_delta:.2})"
    );
    assert!(
        differing_regions >= 2,
        "at least two character regions must differ between presets, got {differing_regions}"
    );

    // No wgpu validation errors and no Golden asset diagnostics may be logged.
    let records = capture.0.lock().expect("log capture mutex");
    let wgpu_errors: Vec<&String> = records
        .iter()
        .filter(|record| is_wgpu_validation_error(record))
        .collect();
    assert!(
        wgpu_errors.is_empty(),
        "expected no wgpu validation errors in logs, got: {wgpu_errors:#?}"
    );
    // Conversion may warn that glTF Genshin extras lose to the ZZZ manifest
    // entries (manifest priority is expected); structured asset diagnostics
    // (`code=...` log records) and error-level diagnostics must be absent.
    let diagnostic_errors: Vec<&String> = records
        .iter()
        .filter(|record| {
            record.contains("bevy_hoyo_npr::assets::diagnostics")
                && (record.starts_with("[ERROR]") || record.contains("code="))
        })
        .collect();
    assert!(
        diagnostic_errors.is_empty(),
        "Golden fixture must log zero asset diagnostics errors, got: {diagnostic_errors:#?}"
    );
}
