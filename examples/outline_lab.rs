//! M2 integration example: dual-preset outline + screen-space depth edge light.
//!
//! The example is headless by default. It loads the Golden fixture manifest,
//! `character.gltf` material definitions and textures from
//! `assets/fixtures/golden/`, converts both preset material sets
//! (`GenshinClassic` and `ZzzHybridPbr`), renders both presets offscreen at
//! 256x256 with `AnimeCameraPreset` (`Msaa::Off`, `Tonemapping::Linear`,
//! `DepthPrepass`, `NormalPrepass`, depth edge light) and outlined character
//! proxy volumes, and writes `m2_genshin_outline.png` /
//! `m2_zzz_outline.png`.
//!
//! It also renders outline-off and edge-light-off variants to print concise
//! performance/overdraw telemetry: frame time, outline mesh/vertex counts, pass
//! states and pixel coverage of both features.
//!
//! Run from the repository root:
//!
//! ```powershell
//! cargo run --example outline_lab
//! cargo run --example outline_lab -- --update-baselines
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
    time::Instant,
};

use bevy::{
    app::{App, PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, AssetServer, Assets, Handle, LoadState, RenderAssetUsages},
    camera::{CameraPlugin, RenderTarget, visibility::NoFrustumCulling},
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
    pbr::PbrPlugin,
    prelude::*,
    render::{
        RenderPlugin,
        render_resource::{
            Extent3d, PrimitiveTopology, TextureDimension, TextureFormat, TextureUsages,
            TextureViewDescriptor, TextureViewDimension,
        },
        renderer::RenderAdapterInfo,
    },
    time::TimePlugin,
    transform::TransformPlugin,
    world_serialization::WorldSerializationPlugin,
};
use bevy_hoyo_npr::{
    AnimeCameraPreset, AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeDayNight, AnimeOutline,
    AnimeOutlineSettings, AnimePreset, AnimeRenderFeatures, GoldenManifest, SlotAssetRef,
    convert_gltf_materials, parse_gltf_document, set_global_render_features,
};
use offscreen::{AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, OffscreenResult};

/// Render target size shared with the committed `m2_*.png` baselines.
const RENDER_SIZE: u32 = 256;
/// Background clear color used by the M2 baselines.
const BACKGROUND_RGB: [u8; 3] = [20, 60, 120];
/// Vertical center of the framed Golden character parts.
const CAMERA_CENTER_Y: f32 = 1.09375;
/// Camera distance along +Z.
const CAMERA_DISTANCE: f32 = 5.0;
/// Directional light direction (surface towards light), matching M1.
const LIGHT_DIR: [f32; 3] = [0.95, 0.0, 0.30];

const MANIFEST_ASSET: &str = "assets/fixtures/golden/manifest.json";
const CHARACTER_GLTF_ASSET: &str = "assets/fixtures/golden/meshes/character.gltf";

/// Closed proxy part using a Golden part material so the inverted-hull outline
/// pass has a real back-face shell to draw (the static Golden fixture itself is
/// made of single-sided planar cards).
struct PartSpec {
    source_material: &'static str,
    center: [f32; 3],
    radii: [f32; 3],
}

const PARTS: [PartSpec; 4] = [
    PartSpec {
        source_material: "body",
        center: [0.0, 0.45, 0.0],
        radii: [0.65, 0.42, 0.28],
    },
    PartSpec {
        source_material: "face",
        center: [0.0, 1.18, 0.12],
        radii: [0.24, 0.24, 0.24],
    },
    PartSpec {
        source_material: "hair",
        center: [0.0, 1.55, 0.0],
        radii: [0.34, 0.20, 0.26],
    },
    PartSpec {
        source_material: "metal",
        center: [0.72, 0.42, 0.08],
        radii: [0.16, 0.30, 0.16],
    },
];

#[derive(Clone, Debug, Default)]
struct SceneStats {
    outline_meshes: usize,
    outline_vertices: usize,
}

#[derive(Clone, Copy, Debug)]
struct PassStatus {
    outline: bool,
    edge_light: bool,
    depth_prepass: bool,
    normal_prepass: bool,
    msaa_off: bool,
    tonemapping_linear: bool,
}

struct RenderOutput {
    image: CapturedImage,
    adapter: AdapterSnapshot,
    stats: SceneStats,
    passes: PassStatus,
    frame_ms: f64,
    capture_ms: f64,
}

fn usage() {
    println!(
        "Usage: cargo run --example outline_lab -- [--headless] [--update-baselines]\n\
         \n\
         --headless           Render windowless offscreen (default).\n\
         --update-baselines   Write tests/baselines/m2_genshin_outline.png and\n\
         \x20                    m2_zzz_outline.png instead of tests/output/."
    );
}

fn normalized(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / len, v[1] / len, v[2] / len]
}

/// Builds the windowless offscreen harness with [`AnimeCharacterPlugin`] and
/// an `AnimeCameraPreset` camera (`Msaa::Off`, `Tonemapping::Linear`, prepasses).
fn new_outline_offscreen(
    config: OffscreenConfig,
    outline_enabled: bool,
    edge_light_enabled: bool,
) -> OffscreenApp {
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
        DepthPrepass,
        NormalPrepass,
        AnimeCameraPreset {
            enable_depth_edge_light: edge_light_enabled,
            enable_hair_shadow: false,
            enable_eyebrow_overlay: false,
            enable_outline: outline_enabled,
            enable_contact_shadows: false,
            enable_character_posm: false,
            enable_logc_lut: false,
            ..AnimeCameraPreset::default()
        },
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

/// Loads every Golden manifest texture through Bevy's asset server and
/// assembles the `Texture2DArray` MatCap texture from its layers.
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

/// Ellipsoid mesh (`POSITION`, `NORMAL`, `UV_0`, indices) used as an
/// outline-capable closed proxy for each Golden material part.
fn ellipsoid_mesh(center: [f32; 3], radii: [f32; 3], segments: u32, rings: u32) -> Mesh {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    for ring in 0..=rings {
        let v = ring as f32 / rings as f32;
        let phi = std::f32::consts::PI * v;
        let sin_phi = phi.sin();
        let cos_phi = phi.cos();
        for segment in 0..=segments {
            let u = segment as f32 / segments as f32;
            let theta = std::f32::consts::TAU * u;
            let dir = [sin_phi * theta.cos(), cos_phi, sin_phi * theta.sin()];
            positions.push([
                center[0] + dir[0] * radii[0],
                center[1] + dir[1] * radii[1],
                center[2] + dir[2] * radii[2],
            ]);
            let n = [dir[0] / radii[0], dir[1] / radii[1], dir[2] / radii[2]];
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            normals.push([n[0] / len, n[1] / len, n[2] / len]);
            uvs.push([u, v]);
        }
    }

    let stride = segments + 1;
    for ring in 0..rings {
        for segment in 0..segments {
            let a = ring * stride + segment;
            let b = (ring + 1) * stride + segment;
            let c = ring * stride + segment + 1;
            let d = (ring + 1) * stride + segment + 1;
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

/// Converts the Golden dual-preset materials, spawns the four outlined proxy
/// parts for `preset`, and attaches the directional light.
fn setup_scene(
    offscreen: &mut OffscreenApp,
    preset: AnimePreset,
    golden_root: &Path,
    outline_enabled: bool,
) -> OffscreenResult<SceneStats> {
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
    if conversion.materials.len() != 8 {
        return Err(format!(
            "golden manifest must convert into 8 dual-preset materials, got {}",
            conversion.materials.len()
        )
        .into());
    }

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

    let mut stats = SceneStats::default();
    {
        let world = offscreen.app.world_mut();
        world.insert_resource(AnimeDayNight { weight: 0.0 });
        for part in &PARTS {
            let material = material_handles
                .get(&(preset, part.source_material.to_string()))
                .cloned()
                .ok_or_else(|| {
                    format!(
                        "no converted material for preset {preset:?} / `{}`",
                        part.source_material
                    )
                })?;
            let mesh = ellipsoid_mesh(part.center, part.radii, 32, 20);
            let vertex_count = mesh.count_vertices();
            let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
            world.spawn((
                Mesh3d(mesh),
                MeshMaterial3d(material),
                Transform::IDENTITY,
                AnimeOutline,
                AnimeOutlineSettings {
                    enabled: outline_enabled,
                    width: 3.0,
                    ..AnimeOutlineSettings::default()
                },
                Visibility::Visible,
                NoFrustumCulling,
            ));
            stats.outline_meshes += 1;
            stats.outline_vertices += vertex_count;
        }

        let light_dir = normalized(LIGHT_DIR);
        let light_transform =
            Transform::from_xyz(light_dir[0] * 5.0, light_dir[1] * 5.0, light_dir[2] * 5.0)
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

    Ok(stats)
}

#[allow(clippy::too_many_arguments)]
fn render_scene(
    preset: AnimePreset,
    golden_root: &Path,
    outline_enabled: bool,
    edge_light_enabled: bool,
) -> OffscreenResult<RenderOutput> {
    set_global_render_features(AnimeRenderFeatures {
        depth_edge_light: edge_light_enabled,
        hair_shadow: false,
    });
    let mut offscreen = new_outline_offscreen(
        OffscreenConfig {
            width: RENDER_SIZE,
            height: RENDER_SIZE,
            clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
            camera_distance: CAMERA_DISTANCE,
            ..default()
        },
        outline_enabled,
        edge_light_enabled,
    );
    let stats = setup_scene(&mut offscreen, preset, golden_root, outline_enabled)?;
    // Let assets/transforms settle before timing steady-state frames.
    offscreen.render_frames(2);
    let frame_start = Instant::now();
    offscreen.render_frames(4);
    let frame_ms = frame_start.elapsed().as_secs_f64() * 1000.0 / 4.0;
    let capture_start = Instant::now();
    let image = offscreen.capture()?;
    let capture_ms = capture_start.elapsed().as_secs_f64() * 1000.0;
    let adapter = offscreen.adapter.clone();

    let passes = {
        let world = offscreen.app.world_mut();
        let mut query = world.query_filtered::<(
            &AnimeCameraPreset,
            Option<&DepthPrepass>,
            Option<&NormalPrepass>,
            Option<&Msaa>,
            Option<&Tonemapping>,
        ), With<Camera3d>>();
        let (preset_component, depth, normal, msaa, tonemapping) = query
            .iter(world)
            .next()
            .ok_or("offscreen camera missing after render")?;
        PassStatus {
            outline: preset_component.enable_outline && outline_enabled,
            edge_light: preset_component.enable_depth_edge_light && edge_light_enabled,
            depth_prepass: depth.is_some(),
            normal_prepass: normal.is_some(),
            msaa_off: msaa.is_some_and(|value| *value == Msaa::Off),
            tonemapping_linear: tonemapping.is_some_and(|value| *value == Tonemapping::Linear),
        }
    };

    Ok(RenderOutput {
        image,
        adapter,
        stats,
        passes,
        frame_ms,
        capture_ms,
    })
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

fn count_brightened_pixels(before: &CapturedImage, after: &CapturedImage, threshold: f32) -> u64 {
    assert_eq!((before.width, before.height), (after.width, after.height));
    let luminance = |pixel: &[u8]| {
        0.2126 * f32::from(pixel[0]) + 0.7152 * f32::from(pixel[1]) + 0.0722 * f32::from(pixel[2])
    };
    let mut brightened = 0u64;
    for (pa, pb) in before
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.pixels.as_chunks::<4>().0.iter())
    {
        if luminance(pb) - luminance(pa) > threshold {
            brightened += 1;
        }
    }
    brightened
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
        (AnimePreset::GenshinClassic, "m2_genshin_outline.png"),
        (AnimePreset::ZzzHybridPbr, "m2_zzz_outline.png"),
    ];
    for (preset, file_name) in renders {
        let baseline = render_scene(preset, &golden_root, true, true)?;
        let outline_off = render_scene(preset, &golden_root, false, true)?;
        let edge_light_off = render_scene(preset, &golden_root, true, false)?;

        let path = output_dir.join(file_name);
        baseline.image.save_png(&path)?;
        let total_pixels = (RENDER_SIZE * RENDER_SIZE) as f64;
        let outline_pixels = count_changed_pixels(&baseline.image, &outline_off.image, 8);
        let edge_light_pixels = count_changed_pixels(&baseline.image, &edge_light_off.image, 8);
        let edge_brightened_pixels =
            count_brightened_pixels(&edge_light_off.image, &baseline.image, 12.0);

        println!(
            "[outline_lab] rendered preset={} saved {} ({}x{})",
            preset.as_str(),
            path.display(),
            baseline.image.width,
            baseline.image.height
        );
        println!(
            "[outline_lab] preset={} backend={} adapter={} device_type={}",
            preset.as_str(),
            baseline.adapter.backend,
            baseline.adapter.adapter,
            baseline.adapter.device_type
        );
        println!(
            "[outline_lab] preset={} frame_ms={:.2} capture_ms={:.2} outline_meshes={} outline_vertices={}",
            preset.as_str(),
            baseline.frame_ms,
            baseline.capture_ms,
            baseline.stats.outline_meshes,
            baseline.stats.outline_vertices
        );
        println!(
            "[outline_lab] preset={} passes outline={} edge_light={} depth_prepass={} normal_prepass={} msaa_off={} tonemapping_linear={}",
            preset.as_str(),
            baseline.passes.outline,
            baseline.passes.edge_light,
            baseline.passes.depth_prepass,
            baseline.passes.normal_prepass,
            baseline.passes.msaa_off,
            baseline.passes.tonemapping_linear
        );
        println!(
            "[outline_lab] preset={} coverage outline={}px ({:.2}%) edge_light={}px ({:.2}%) edge_light_brightened={}px",
            preset.as_str(),
            outline_pixels,
            outline_pixels as f64 / total_pixels * 100.0,
            edge_light_pixels,
            edge_light_pixels as f64 / total_pixels * 100.0,
            edge_brightened_pixels
        );
    }

    // Restore process-global render feature defaults.
    set_global_render_features(AnimeRenderFeatures::default());
    Ok(())
}
