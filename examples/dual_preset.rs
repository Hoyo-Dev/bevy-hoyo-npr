//! M1 integration example: renders the Golden fixture character with both
//! `AnimePreset::GenshinClassic` and `AnimePreset::ZzzHybridPbr`.
//!
//! The example is headless by default: it loads
//! `assets/fixtures/golden/manifest.json` and `character.gltf`, converts the
//! manifest materials into the two preset material sets, renders both offscreen
//! scenes at 256x256 with `Msaa::Off`, `Tonemapping::Linear`, `DepthPrepass`,
//! `NormalPrepass`, `HeadDirectionTracker` and `AnimeDayNight`, and writes
//! `m1_genshin.png` / `m1_zzz.png`.
//!
//! Run from the repository root:
//!
//! ```powershell
//! cargo run --example dual_preset
//! cargo run --example dual_preset -- --update-baselines
//! ```
//!
//! By default the PNGs are written to `tests/output/` (git-ignored).
//! `--update-baselines` writes them to `tests/baselines/` instead.

#[path = "../tests/common/offscreen.rs"]
mod offscreen;

use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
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
    GoldenManifest, HeadDirectionTracker, MaterialConversionResult, SlotAssetRef,
    convert_gltf_materials, parse_gltf_document,
};
use offscreen::{AdapterSnapshot, OffscreenApp, OffscreenConfig, OffscreenResult};

/// Render target size shared with the committed `m1_*.png` baselines.
const RENDER_SIZE: u32 = 256;
/// Background clear color used by the M1 baselines.
const BACKGROUND_RGB: [u8; 3] = [20, 60, 120];
/// Vertical center of the framed Golden character cards.
const CAMERA_CENTER_Y: f32 = 1.09375;
/// Camera distance along +Z.
const CAMERA_DISTANCE: f32 = 5.0;
/// Directional light direction (surface towards light), matching MAT-04 probes.
const LIGHT_DIR: [f32; 3] = [0.95, 0.0, 0.30];

const MANIFEST_ASSET: &str = "assets/fixtures/golden/manifest.json";
const CHARACTER_GLTF_ASSET: &str = "assets/fixtures/golden/meshes/character.gltf";
const GOLDEN_GLTF_ASSET_PATH: &str = "fixtures/golden/meshes/character.gltf";

fn usage() {
    println!(
        "Usage: cargo run --example dual_preset -- [--headless] [--update-baselines]\n\
         \n\
         --headless           Render windowless offscreen (default).\n\
         --update-baselines   Write tests/baselines/m1_genshin.png and m1_zzz.png\n\
         \x20                    instead of tests/output/."
    );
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

/// Builds the windowless offscreen harness with [`AnimeCharacterPlugin`] and
/// the manual default-camera contract (`Msaa::Off`, `Tonemapping::Linear`,
/// `DepthPrepass`, `NormalPrepass`).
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
        "[dual_preset] wgpu backend={} adapter={} device_type={} driver={}",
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

/// Loads every Golden manifest texture through Bevy's asset server (with its
/// `.meta`) and assembles the `Texture2DArray` MatCap texture from its layers.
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

/// Sets up the Golden character scene for `preset`: parses the manifest and
/// `character.gltf`, converts both preset material sets, spawns the glTF scene,
/// swaps in the preset's materials, and attaches the head tracker.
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
    if !conversion.is_clean() {
        return Err(format!(
            "golden conversion produced diagnostics: {:#?}",
            conversion.diagnostics
        )
        .into());
    }
    assert_eq!(
        conversion.materials.len(),
        8,
        "golden manifest must convert into 8 dual-preset materials"
    );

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
    if !scene_spawned {
        return Err("timed out waiting for character.gltf scene to spawn".into());
    }

    let world = offscreen.app.world_mut();
    let replacements: Vec<(Entity, String)> = {
        let mut query = world.query::<(Entity, &GltfMaterialName)>();
        query
            .iter(world)
            .map(|(entity, material)| (entity, material.0.clone()))
            .collect()
    };
    if replacements.len() != 4 {
        return Err(format!(
            "expected 4 glTF primitives on the Golden character, found {}",
            replacements.len()
        )
        .into());
    }
    for (entity, source_material) in replacements {
        let handle = material_handles
            .get(&(preset, source_material.clone()))
            .ok_or_else(|| {
                format!("no converted material for preset {preset:?} / `{source_material}`")
            })?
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
    let root_entity =
        root_entity.ok_or("spawned Golden character is missing the `GoldenCharacter` root")?;
    let head_entity = head_entity.ok_or("spawned Golden character is missing the `Head` node")?;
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
    let golden_root = repo_root.join("assets/fixtures/golden");
    let output_dir = if update_baselines {
        repo_root.join("tests/baselines")
    } else {
        repo_root.join("tests/output")
    };
    fs::create_dir_all(&output_dir)?;

    let renders = [
        (AnimePreset::GenshinClassic, "m1_genshin.png"),
        (AnimePreset::ZzzHybridPbr, "m1_zzz.png"),
    ];
    for (preset, file_name) in renders {
        let mut offscreen = new_dual_preset_offscreen(OffscreenConfig {
            width: RENDER_SIZE,
            height: RENDER_SIZE,
            clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
            camera_distance: CAMERA_DISTANCE,
            ..default()
        });
        let conversion = setup_scene(&mut offscreen, preset, &golden_root)?;
        let count = conversion
            .materials
            .iter()
            .filter(|entry| entry.material.preset == preset)
            .count();
        let image = offscreen.capture()?;
        let path = output_dir.join(file_name);
        image.save_png(&path)?;
        println!(
            "[dual_preset] preset={} materials={} saved {} ({}x{})",
            preset.as_str(),
            count,
            path.display(),
            image.width,
            image.height
        );
    }
    Ok(())
}
