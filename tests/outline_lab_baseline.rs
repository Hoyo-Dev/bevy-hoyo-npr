//! M2 outline + depth edge light offscreen pixel baseline regression test
//! (`OUT-05`).
//!
//! Ignored by the default CPU gate; run with `.\scripts\check.ps1 -Gpu`.
//! Renders the Golden dual-preset materials on outline-capable closed proxy
//! volumes with `AnimeOutline` + `AnimeCameraPreset` screen-space depth edge
//! light, compares region means against the committed 256x256 baselines in
//! `tests/baselines/m2_*_outline.png`, verifies that disabling outline and
//! disabling depth edge light each produce a distinct pixel difference, and
//! asserts zero wgpu validation errors.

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
    log::{
        tracing::{
            self, Event as TracingEvent, Level, Subscriber,
            field::{Field, Visit},
        },
        tracing_subscriber::prelude::*,
    },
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

/// Region means must stay within this many sRGB byte units of the baseline.
const BASELINE_TOLERANCE: f32 = 12.0;

const BACKGROUND_REGION: PixelRegion = PixelRegion::new(8, 8, 32, 32);
const FACE_REGION: PixelRegion = PixelRegion::new(110, 110, 24, 24);
const HAIR_REGION: PixelRegion = PixelRegion::new(108, 89, 40, 16);
const BODY_REGION: PixelRegion = PixelRegion::new(94, 150, 68, 34);
const METAL_REGION: PixelRegion = PixelRegion::new(164, 154, 18, 28);

const REGIONS: [(&str, PixelRegion); 5] = [
    ("background", BACKGROUND_REGION),
    ("face", FACE_REGION),
    ("hair", HAIR_REGION),
    ("body", BODY_REGION),
    ("metal", METAL_REGION),
];

const OBJECT_REGIONS: [(&str, PixelRegion); 4] = [
    ("face", FACE_REGION),
    ("hair", HAIR_REGION),
    ("body", BODY_REGION),
    ("metal", METAL_REGION),
];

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
    println!(
        "[outline_lab_baseline] wgpu backend={} adapter={} device_type={} driver={}",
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

fn setup_scene(
    offscreen: &mut OffscreenApp,
    preset: AnimePreset,
    golden_root: &Path,
    outline_enabled: bool,
) -> OffscreenResult<()> {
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

    Ok(())
}

fn render_scene(
    preset: AnimePreset,
    golden_root: &Path,
    outline_enabled: bool,
    edge_light_enabled: bool,
) -> OffscreenResult<CapturedImage> {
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
    setup_scene(&mut offscreen, preset, golden_root, outline_enabled)?;
    offscreen.capture()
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

fn is_wgpu_validation_error(record: &str) -> bool {
    let lower = record.to_lowercase();
    if !lower.contains("wgpu") && !lower.contains("validation error") {
        return false;
    }
    lower.contains("validation") || lower.contains("error") || lower.contains("invalid")
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn outline_lab_gpu_offscreen_matches_baselines_and_toggles_features() {
    let capture = LogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(capture.clone());
    let _ = tracing::subscriber::set_global_default(subscriber);

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let golden_root = repo_root.join("assets/fixtures/golden");

    let renders = [
        (AnimePreset::GenshinClassic, "m2_genshin_outline.png"),
        (AnimePreset::ZzzHybridPbr, "m2_zzz_outline.png"),
    ];
    let mut baselines: Vec<CapturedImage> = Vec::new();

    for (preset, file_name) in renders {
        let baseline = render_scene(preset, &golden_root, true, true)
            .unwrap_or_else(|err| panic!("outline_lab render failed for {preset:?}: {err}"));
        let outline_off = render_scene(preset, &golden_root, false, true)
            .unwrap_or_else(|err| panic!("outline-off render failed for {preset:?}: {err}"));
        let edge_light_off = render_scene(preset, &golden_root, true, false)
            .unwrap_or_else(|err| panic!("edge-light-off render failed for {preset:?}: {err}"));
        assert_eq!(
            (baseline.width, baseline.height),
            (RENDER_SIZE, RENDER_SIZE)
        );

        let stem = file_name.trim_end_matches(".png");
        baseline
            .save_png(offscreen_output_path(format!("{stem}.png")))
            .unwrap_or_else(|err| panic!("failed to save {stem}: {err}"));
        outline_off
            .save_png(offscreen_output_path(format!("{stem}_outline_off.png")))
            .unwrap_or_else(|err| panic!("failed to save {stem}_outline_off: {err}"));
        edge_light_off
            .save_png(offscreen_output_path(format!("{stem}_edge_light_off.png")))
            .unwrap_or_else(|err| panic!("failed to save {stem}_edge_light_off: {err}"));

        let baseline_path = repo_root.join("tests/baselines").join(file_name);
        assert!(
            baseline_path.is_file(),
            "missing baseline PNG {}; regenerate with `cargo run --example outline_lab -- --update-baselines`",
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

        let captured_means = region_means(&baseline);
        let committed_means = region_means(&committed);
        println!(
            "[outline_lab_baseline] {file_name} captured: {}",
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

        // Disabling outline or depth edge light must each produce a clearly
        // distinct image relative to the baseline.
        let outline_pixels = count_changed_pixels(&baseline, &outline_off, 8);
        let edge_light_pixels = count_changed_pixels(&baseline, &edge_light_off, 8);
        let edge_brightened = count_brightened_pixels(&edge_light_off, &baseline, 12.0);
        println!(
            "[outline_lab_baseline] {file_name} outline_pixels={outline_pixels} \
             edge_light_pixels={edge_light_pixels} edge_light_brightened={edge_brightened}"
        );
        assert!(
            outline_pixels >= 300,
            "{file_name}: disabling outline must change at least 300 pixels, got {outline_pixels}"
        );
        assert!(
            edge_light_pixels >= 80,
            "{file_name}: disabling depth edge light must change at least 80 pixels, got {edge_light_pixels}"
        );
        assert!(
            edge_brightened >= 20,
            "{file_name}: depth edge light must brighten at least 20 pixels, got {edge_brightened}"
        );

        baselines.push(baseline);
    }

    // Genshin and ZZZ outlines/shading must remain visually distinguishable.
    let genshin_means = region_means(&baselines[0]);
    let zzz_means = region_means(&baselines[1]);
    let mut max_delta = 0.0_f32;
    let mut differing_regions = 0usize;
    for (label, _) in OBJECT_REGIONS {
        let a = genshin_means[label];
        let b = zzz_means[label];
        let delta = (0..3)
            .map(|channel| (a[channel] - b[channel]).abs())
            .fold(0.0_f32, f32::max);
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
