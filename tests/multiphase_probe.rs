//! FND-07 custom multi-phase and depth-stencil capability probe.
//!
//! CPU tests cover `StencilSupport`'s frozen fallback matrix, `AnimeRenderSet`
//! ordering set registration and plugin construction without a window. The
//! ignored GPU test renders `assets/fixtures/golden/meshes/rigged_morph.gltf`
//! through the standalone [`MultiphaseProbePlugin`] custom `Core3d` phase in
//! bind, rotated-`Head` and `puff`-morph poses, asserts the magenta probe
//! pixels follow the pose/morph, checks captured logs for wgpu validation
//! errors and prints/records the selected wgpu backend and depth-stencil
//! format support.

mod common;

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use bevy::prelude::ChildOf;
use bevy::{
    app::{PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, AssetServer, LoadState},
    camera::{CameraPlugin, RenderTarget, visibility::NoFrustumCulling},
    core_pipeline::{
        CorePipelinePlugin,
        tonemapping::{DebandDither, Tonemapping},
    },
    diagnostic::FrameCountPlugin,
    gizmos::GizmoPlugin,
    gltf::{Gltf, GltfMesh, GltfPlugin, GltfSkin},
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
    math::{Quat, Vec3},
    mesh::{Mesh3d, MeshPlugin, morph::MeshMorphWeights, skinning::SkinnedMesh},
    pbr::{MeshMaterial3d, PbrPlugin, StandardMaterial},
    prelude::*,
    render::{
        RenderPlugin,
        render_resource::{TextureFormat, TextureUsages, WgpuFeatures},
        renderer::{RenderAdapterInfo, RenderDevice},
    },
    time::TimePlugin,
    transform::TransformPlugin,
    world_serialization::WorldAsset,
};
use bevy_hoyo_npr::{AnimeRenderSet, MultiphaseProbe, MultiphaseProbePlugin, StencilSupport};
use common::{
    golden_gen::rigged_morph,
    offscreen::{
        AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion, load_png,
        offscreen_output_path,
    },
};
use wesl::{
    CompileOptions, Resolver,
    error::ResolveError,
    syntax::{ModulePath, PathOrigin},
};

const BACKGROUND_RGB: [u8; 3] = [16, 32, 72];

/// Builds a headless offscreen harness with the standalone probe plugin
/// installed before plugin finish (mirrors `OffscreenApp::new`).
fn new_probe_offscreen(config: OffscreenConfig) -> OffscreenApp {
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
    app.add_plugins((MultiphaseProbePlugin, ScheduleRunnerPlugin::run_once()));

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
        Transform::from_xyz(0.0, 0.0, config.camera_distance).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    OffscreenApp {
        app,
        target,
        config,
        adapter,
    }
}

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

fn is_debug_magenta(pixel: [u8; 4]) -> bool {
    pixel[0] >= 200 && pixel[2] >= 200 && pixel[1] <= 80
}

fn count_debug_pixels(image: &CapturedImage, region: PixelRegion) -> u32 {
    let x_end = region.x + region.width;
    let y_end = region.y + region.height;
    let mut count = 0;
    for y in region.y..y_end {
        for x in region.x..x_end {
            if image.pixel(x, y).is_some_and(is_debug_magenta) {
                count += 1;
            }
        }
    }
    count
}

fn count_debug_mask_diff(a: &CapturedImage, b: &CapturedImage, region: PixelRegion) -> u32 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let x_end = region.x + region.width;
    let y_end = region.y + region.height;
    let mut count = 0;
    for y in region.y..y_end {
        for x in region.x..x_end {
            let a_debug = a.pixel(x, y).is_some_and(is_debug_magenta);
            let b_debug = b.pixel(x, y).is_some_and(is_debug_magenta);
            if a_debug != b_debug {
                count += 1;
            }
        }
    }
    count
}

fn write_capability_report(lines: &str) -> std::path::PathBuf {
    let path = offscreen_output_path("multiphase_probe_capabilities.txt");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create tests/output directory");
    }
    fs::write(&path, lines).expect("write capability report");
    path
}

const PROBE_SHADER_ROOT_MODULE: &str = "bevy_hoyo_npr::shaders::multiphase_probe";

struct ProbeShaderSources {
    sources: HashMap<String, String>,
}

impl Resolver for ProbeShaderSources {
    fn resolve_source<'a>(&'a self, path: &ModulePath) -> Result<Cow<'a, str>, ResolveError> {
        let key = match &path.origin {
            PathOrigin::Package(package) => {
                let canonical = package.rsplit('/').next().unwrap_or(package.as_str());
                if canonical == "constants" {
                    return Ok(Cow::Borrowed("const MATERIAL_BIND_GROUP = 2;\n"));
                }
                let mut key = canonical.to_string();
                for component in &path.components {
                    key.push_str("::");
                    key.push_str(component);
                }
                key
            }
            PathOrigin::Absolute => path
                .components
                .iter()
                .map(|component| component.trim_end_matches(".wesl"))
                .collect::<Vec<_>>()
                .join("::"),
            PathOrigin::Relative(_) => {
                return Err(ResolveError::ModuleNotFound(
                    path.clone(),
                    "relative WESL paths are not resolved in this test".to_string(),
                ));
            }
        };
        self.sources
            .get(&key)
            .map(|source| Cow::Borrowed(source.as_str()))
            .ok_or_else(|| ResolveError::ModuleNotFound(path.clone(), key.clone()))
    }
}

fn collect_wesl_sources(dir: &Path, prefix: &str, out: &mut HashMap<String, String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            collect_wesl_sources(&path, &format!("{prefix}::{name}"), out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("wesl") {
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if let Ok(source) = fs::read_to_string(&path) {
                out.insert(format!("{prefix}::{stem}"), source);
            }
        }
    }
}

fn locked_package_version(package_name: &str) -> Result<String, String> {
    let lock_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.lock");
    let lock = fs::read_to_string(&lock_path)
        .map_err(|err| format!("failed to read {}: {err}", lock_path.display()))?;
    let mut lines = lock.lines();
    while let Some(line) = lines.next() {
        if line.trim() == format!("name = \"{package_name}\"") {
            for next in lines.by_ref() {
                let trimmed = next.trim();
                if let Some(rest) = trimmed.strip_prefix("version = \"")
                    && let Some(version) = rest.strip_suffix('"')
                {
                    return Ok(version.to_string());
                }
                if trimmed.starts_with("[[package]]") {
                    break;
                }
            }
        }
    }
    Err(format!(
        "package `{package_name}` is not present in {}",
        lock_path.display()
    ))
}

fn probe_shader_sources() -> Result<&'static ProbeShaderSources, String> {
    static SOURCES: OnceLock<Result<ProbeShaderSources, String>> = OnceLock::new();
    SOURCES
        .get_or_init(|| {
            let bevy_version = locked_package_version("bevy_pbr")?;
            let mut cargo_homes = Vec::new();
            if let Some(cargo_home) = env::var_os("CARGO_HOME") {
                cargo_homes.push(PathBuf::from(cargo_home));
            }
            if let Some(user_profile) = env::var_os("USERPROFILE") {
                cargo_homes.push(PathBuf::from(user_profile).join(".cargo"));
            }
            if let Some(home) = env::var_os("HOME") {
                cargo_homes.push(PathBuf::from(home).join(".cargo"));
            }
            let mut checked = Vec::new();
            for cargo_home in cargo_homes {
                let registry_src = cargo_home.join("registry").join("src");
                checked.push(
                    registry_src
                        .join("<hash>")
                        .join(format!("bevy_pbr-{bevy_version}"))
                        .display()
                        .to_string(),
                );
                let Ok(hash_entries) = fs::read_dir(&registry_src) else {
                    continue;
                };
                for hash_entry in hash_entries.flatten() {
                    let hash_root = hash_entry.path();
                    if !hash_root.join(format!("bevy_pbr-{bevy_version}")).is_dir() {
                        continue;
                    }
                    let mut sources = HashMap::new();
                    for package_entry in fs::read_dir(&hash_root)
                        .map_err(|err| format!("failed to list {}: {err}", hash_root.display()))?
                        .flatten()
                    {
                        let name = package_entry.file_name().to_string_lossy().to_string();
                        if !name.starts_with("bevy_") {
                            continue;
                        }
                        let Some((package_name, _)) = name.rsplit_once('-') else {
                            continue;
                        };
                        let src_dir = package_entry.path().join("src");
                        if src_dir.is_dir() {
                            collect_wesl_sources(
                                &src_dir,
                                &package_name.replace('-', "_"),
                                &mut sources,
                            );
                        }
                    }
                    sources.insert(
                        PROBE_SHADER_ROOT_MODULE.to_string(),
                        include_str!("../src/shaders/multiphase_probe.wesl").to_string(),
                    );
                    return Ok(ProbeShaderSources { sources });
                }
            }
            Err(format!(
                "could not locate bevy_pbr-{bevy_version} in the local Cargo registry; checked {}",
                checked.join(", ")
            ))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn compile_and_validate_probe_shader(defs: &[&str]) {
    let sources = probe_shader_sources().unwrap_or_else(|err| panic!("{err}"));
    let module_path: ModulePath = PROBE_SHADER_ROOT_MODULE
        .parse()
        .expect("probe shader module path must parse");
    let mut options = CompileOptions {
        imports: true,
        condcomp: true,
        visibility: false,
        ..Default::default()
    };
    for name in defs {
        options.features.set(*name, true);
    }
    let compiled = wesl::compile(&module_path, &options, sources).unwrap_or_else(|error| {
        panic!(
            "WESL compilation failed for multiphase_probe.wesl with defs {defs:?}: {}",
            error.diagnostic().render_plain()
        )
    });
    let wgsl = compiled.to_string();
    assert!(wgsl.contains("fn vertex"));
    assert!(wgsl.contains("fn fragment"));
    let module = naga::front::wgsl::parse_str(&wgsl).unwrap_or_else(|error| {
        panic!("naga WGSL parse failed for probe shader with defs {defs:?}: {error:?}\n{wgsl}")
    });
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    if let Err(error) = validator.validate(&module) {
        panic!("naga validation failed for probe shader with defs {defs:?}: {error:?}\n{wgsl}");
    }
}

#[test]
fn multiphase_probe_wesl_compiles_for_mesh_skin_and_morph_defs() {
    const FULL_ATTRS: [&str; 8] = [
        "MESH_PIPELINE",
        "VERTEX_OUTPUT_INSTANCE_INDEX",
        "VERTEX_POSITIONS",
        "VERTEX_NORMALS",
        "VERTEX_UVS",
        "VERTEX_UVS_A",
        "VERTEX_TANGENTS",
        "VERTEX_COLORS",
    ];
    let mut skinned_morphed = FULL_ATTRS.to_vec();
    skinned_morphed.extend(["SKINNED", "MORPH_TARGETS"]);
    compile_and_validate_probe_shader(&skinned_morphed);

    let mut skinned = FULL_ATTRS.to_vec();
    skinned.push("SKINNED");
    compile_and_validate_probe_shader(&skinned);

    let mut morphed = FULL_ATTRS.to_vec();
    morphed.push("MORPH_TARGETS");
    compile_and_validate_probe_shader(&morphed);

    compile_and_validate_probe_shader(&FULL_ATTRS);

    compile_and_validate_probe_shader(&[
        "MESH_PIPELINE",
        "VERTEX_OUTPUT_INSTANCE_INDEX",
        "VERTEX_POSITIONS",
    ]);
}

#[test]
fn stencil_support_fallbacks_and_texture_formats() {
    assert_eq!(
        StencilSupport::select_from(true, true),
        StencilSupport::Depth32FloatStencil8
    );
    assert_eq!(
        StencilSupport::select_from(true, false),
        StencilSupport::Depth32FloatStencil8
    );
    assert_eq!(
        StencilSupport::select_from(false, true),
        StencilSupport::Depth24PlusStencil8
    );
    assert_eq!(
        StencilSupport::select_from(false, false),
        StencilSupport::Disabled
    );

    assert_eq!(
        StencilSupport::Depth32FloatStencil8.texture_format(),
        Some(TextureFormat::Depth32FloatStencil8)
    );
    assert_eq!(
        StencilSupport::Depth24PlusStencil8.texture_format(),
        Some(TextureFormat::Depth24PlusStencil8)
    );
    assert_eq!(StencilSupport::Disabled.texture_format(), None);

    let mut variants = HashSet::new();
    variants.insert(StencilSupport::Depth32FloatStencil8);
    variants.insert(StencilSupport::Depth32FloatStencil8);
    variants.insert(StencilSupport::Depth24PlusStencil8);
    variants.insert(StencilSupport::Disabled);
    assert_eq!(variants.len(), 3);
    assert_eq!(format!("{:?}", StencilSupport::Disabled), "Disabled");
}

#[test]
fn multiphase_types_and_render_sets_construct_and_register_without_window() {
    let render_sets = [
        AnimeRenderSet::PrepassHairMask,
        AnimeRenderSet::Outline,
        AnimeRenderSet::EyebrowOverlay,
        AnimeRenderSet::ShadowFeatures,
        AnimeRenderSet::PostLogcLut,
    ];
    let unique: HashSet<_> = render_sets.iter().cloned().collect();
    assert_eq!(unique.len(), 5);
    assert_eq!(
        format!("{:?}", AnimeRenderSet::PrepassHairMask),
        "PrepassHairMask"
    );

    fn assert_default<T: Default>() {}
    assert_default::<MultiphaseProbe>();
    let probe = MultiphaseProbe;
    assert_eq!(format!("{probe:?}"), "MultiphaseProbe");

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, MultiphaseProbePlugin));
    app.configure_sets(
        Update,
        (
            AnimeRenderSet::PrepassHairMask,
            AnimeRenderSet::Outline,
            AnimeRenderSet::EyebrowOverlay,
            AnimeRenderSet::ShadowFeatures,
            AnimeRenderSet::PostLogcLut,
        ),
    );
    app.add_systems(Update, (|| {}).in_set(AnimeRenderSet::Outline));
    app.update();
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_multiphase_probe_renders_skinned_morph_outline() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut offscreen = new_probe_offscreen(OffscreenConfig {
        width: 256,
        height: 256,
        clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
        camera_distance: 3.0,
        ..OffscreenConfig::default()
    });
    offscreen.app.init_asset::<WorldAsset>();

    let camera = {
        let world = offscreen.app.world_mut();
        let mut query = world.query_filtered::<Entity, With<Camera3d>>();
        query.iter(world).next().expect("offscreen camera missing")
    };
    offscreen
        .app
        .world_mut()
        .entity_mut(camera)
        .insert(Transform::from_xyz(0.0, 1.1, 3.0).looking_at(Vec3::new(0.0, 1.1, 0.0), Vec3::Y));

    let render_device = offscreen.app.world().resource::<RenderDevice>().clone();
    let features = render_device.features();
    let has_d32fs8 = features.contains(WgpuFeatures::DEPTH32FLOAT_STENCIL8);
    let has_d24s8 = true;
    let selected_stencil = StencilSupport::probe_render_device(&render_device);
    println!(
        "[multiphase_probe] wgpu backend={} adapter={} device_type={} driver={} driver_info={}",
        offscreen.adapter.backend,
        offscreen.adapter.adapter,
        offscreen.adapter.device_type,
        offscreen.adapter.driver,
        offscreen.adapter.driver_info
    );
    println!(
        "[multiphase_probe] depth-stencil support: Depth32FloatStencil8={} Depth24PlusStencil8={} selected={:?} format={:?}",
        has_d32fs8,
        has_d24s8,
        selected_stencil,
        selected_stencil.texture_format()
    );
    assert!(
        selected_stencil.texture_format().is_some(),
        "at least one depth-stencil format must be supported on the GPU test device"
    );

    let gltf_handle: Handle<Gltf> = offscreen
        .app
        .world()
        .resource::<AssetServer>()
        .load("fixtures/golden/meshes/rigged_morph.gltf");
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut loaded = false;
    while Instant::now() < deadline {
        offscreen.app.update();
        let server = offscreen.app.world().resource::<AssetServer>();
        match server.load_state(gltf_handle.id()) {
            LoadState::Loaded => {
                loaded = true;
                break;
            }
            LoadState::Failed(err) => {
                panic!("OffscreenApp failed to load rigged_morph.gltf: {err}")
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        loaded,
        "timed out waiting for OffscreenApp to load rigged_morph.gltf"
    );

    let part_names = rigged_morph::RIGGED_PRIMITIVES;
    let (mesh_handles, inverse_bindposes_handle) = {
        let world = offscreen.app.world();
        let gltfs = world.resource::<Assets<Gltf>>();
        let gltf = gltfs
            .get(&gltf_handle)
            .expect("loaded Gltf asset should be present");
        let gltf_meshes = world.resource::<Assets<GltfMesh>>();
        let gltf_skins = world.resource::<Assets<GltfSkin>>();
        assert_eq!(gltf.skins.len(), 1);
        let skin = gltf_skins
            .get(&gltf.skins[0])
            .expect("loaded GltfSkin asset should be present");
        let inverse_bindposes_handle = skin.inverse_bind_matrices.clone();
        let mut mesh_handles = Vec::with_capacity(part_names.len());
        for part_name in part_names {
            let gltf_mesh_handle = gltf
                .named_meshes
                .get(part_name)
                .unwrap_or_else(|| panic!("missing named gltf mesh {part_name}"));
            let gltf_mesh = gltf_meshes
                .get(gltf_mesh_handle)
                .unwrap_or_else(|| panic!("missing GltfMesh asset for {part_name}"));
            mesh_handles.push((part_name, gltf_mesh.primitives[0].mesh.clone()));
        }
        (mesh_handles, inverse_bindposes_handle)
    };

    let colors = [
        Color::srgb_u8(60, 180, 80),
        Color::srgb_u8(255, 200, 190),
        Color::srgb_u8(20, 20, 20),
        Color::srgb_u8(200, 60, 40),
    ];
    let (head_joint, face_entity) = {
        let world = offscreen.app.world_mut();
        let materials: Vec<Handle<StandardMaterial>> = {
            let mut materials = world.resource_mut::<Assets<StandardMaterial>>();
            colors
                .into_iter()
                .map(|color| {
                    materials.add(StandardMaterial {
                        base_color: color,
                        unlit: true,
                        ..StandardMaterial::default()
                    })
                })
                .collect()
        };
        let root_joint = world.spawn((Transform::IDENTITY, Name::new("Root"))).id();
        let head_joint = world
            .spawn((
                Transform::from_xyz(0.0, rigged_morph::HEAD_PIVOT_Y, 0.0),
                Name::new("Head"),
                ChildOf(root_joint),
            ))
            .id();
        let mut face_entity: Option<Entity> = None;
        for (index, (part_name, mesh_handle)) in mesh_handles.into_iter().enumerate() {
            let mut entity = world.spawn((
                Mesh3d(mesh_handle),
                MeshMaterial3d(materials[index].clone()),
                SkinnedMesh {
                    inverse_bindposes: inverse_bindposes_handle.clone(),
                    joints: vec![root_joint, head_joint],
                },
                Transform::IDENTITY,
                Visibility::Visible,
                NoFrustumCulling,
                MultiphaseProbe,
                Name::new(format!("Probe{part_name}")),
            ));
            if part_name == "face" {
                entity.insert(MeshMorphWeights::Value { weights: vec![0.0] });
                face_entity = Some(entity.id());
            }
        }
        (
            head_joint,
            face_entity.expect("face primitive must have been spawned"),
        )
    };

    let full_region = PixelRegion::full(256, 256);
    let background_region = PixelRegion::new(4, 4, 20, 20);
    let head_region = PixelRegion::new(24, 8, 208, 130);
    let body_region = PixelRegion::new(100, 165, 40, 40);

    // 1. Bind-pose baseline.
    let (base_image, base_path) = offscreen
        .capture_and_save("multiphase_probe_base.png")
        .expect("baseline multiphase probe render should succeed");
    assert_eq!(
        base_path,
        offscreen_output_path("multiphase_probe_base.png")
    );
    assert!(base_path.is_file());
    let base_debug = count_debug_pixels(&base_image, full_region);
    let base_head_debug = count_debug_pixels(&base_image, head_region);
    let base_body_debug = count_debug_pixels(&base_image, body_region);
    let base_background_debug = count_debug_pixels(&base_image, background_region);
    println!(
        "[multiphase_probe] base debug pixels: full={base_debug} head={base_head_debug} body={base_body_debug} background={base_background_debug}"
    );
    assert!(
        base_debug > 500,
        "custom probe pass must draw visible magenta debug pixels, got {base_debug}"
    );
    assert!(
        base_head_debug > 100 && base_body_debug > 100,
        "probe debug pixels must cover the skinned character parts (head={base_head_debug}, body={base_body_debug})"
    );
    assert_eq!(
        base_background_debug, 0,
        "probe pass must not draw non-marked background pixels"
    );

    // 2. Rotate the Head joint: probe pixels built from skinning must follow.
    {
        let world = offscreen.app.world_mut();
        let mut head_mut = world.entity_mut(head_joint);
        head_mut
            .get_mut::<Transform>()
            .expect("Head joint Transform")
            .rotation = Quat::from_rotation_z(0.6);
    }
    let (pose_image, pose_path) = offscreen
        .capture_and_save("multiphase_probe_head_pose.png")
        .expect("Head-pose multiphase probe render should succeed");
    assert_eq!(
        pose_path,
        offscreen_output_path("multiphase_probe_head_pose.png")
    );
    let pose_debug = count_debug_pixels(&pose_image, full_region);
    let pose_head_diff = count_debug_mask_diff(&base_image, &pose_image, head_region);
    let pose_body_diff = count_debug_mask_diff(&base_image, &pose_image, body_region);
    println!(
        "[multiphase_probe] Head pose debug pixels={pose_debug} head mask diff={pose_head_diff} body mask diff={pose_body_diff}"
    );
    assert!(
        pose_debug > 500,
        "probe pass must keep drawing after Head bone rotation, got {pose_debug}"
    );
    assert!(
        pose_head_diff > 500,
        "rotating Head must move the skinned probe debug pixels in the head region, diff={pose_head_diff}"
    );
    assert!(
        pose_body_diff <= 50,
        "Root-weighted body probe pixels must not move when only Head rotates, diff={pose_body_diff}"
    );

    // 3. Reset Head and set the puff morph weight to 1.0: probe pixels built
    //    from morph targets must follow the deformation.
    {
        let world = offscreen.app.world_mut();
        {
            let mut head_mut = world.entity_mut(head_joint);
            head_mut
                .get_mut::<Transform>()
                .expect("Head joint Transform")
                .rotation = Quat::IDENTITY;
        }
        {
            let mut face_mut = world.entity_mut(face_entity);
            let mut morph_weights = face_mut
                .get_mut::<MeshMorphWeights>()
                .expect("face MeshMorphWeights");
            *morph_weights = MeshMorphWeights::Value { weights: vec![1.0] };
        }
    }
    let (puff_image, puff_path) = offscreen
        .capture_and_save("multiphase_probe_puff.png")
        .expect("puff-morph multiphase probe render should succeed");
    assert_eq!(
        puff_path,
        offscreen_output_path("multiphase_probe_puff.png")
    );
    let puff_debug = count_debug_pixels(&puff_image, full_region);
    let puff_head_diff = count_debug_mask_diff(&base_image, &puff_image, head_region);
    let puff_body_diff = count_debug_mask_diff(&base_image, &puff_image, body_region);
    println!(
        "[multiphase_probe] puff morph debug pixels={puff_debug} head mask diff={puff_head_diff} body mask diff={puff_body_diff}"
    );
    assert!(
        puff_debug > 500,
        "probe pass must keep drawing with puff morph active, got {puff_debug}"
    );
    assert!(
        puff_head_diff > 500,
        "puff morph weight 1.0 must move the morphed probe debug pixels, diff={puff_head_diff}"
    );
    assert!(
        puff_body_diff <= 50,
        "body probe pixels must not move when only the face morph changes, diff={puff_body_diff}"
    );

    // Saved PNG artifacts round-trip and retain probe debug pixels.
    let reloaded_base = load_png(&base_path).expect("baseline probe PNG should reload");
    assert_eq!((reloaded_base.width, reloaded_base.height), (256, 256));
    assert!(
        count_debug_pixels(&reloaded_base, full_region) > 500,
        "saved baseline PNG must show magenta probe debug pixels"
    );

    load_png(&pose_path).expect("Head-pose probe PNG should reload");
    load_png(&puff_path).expect("puff-morph probe PNG should reload");

    let report_path = write_capability_report(&format!(
        "backend={}\nadapter={}\ndevice_type={}\ndriver={}\nDepth32FloatStencil8={}\nDepth24PlusStencil8={}\nselected_stencil_support={:?}\nselected_texture_format={:?}\nbase_debug_pixels={}\npose_head_mask_diff={}\npuff_head_mask_diff={}\n",
        offscreen.adapter.backend,
        offscreen.adapter.adapter,
        offscreen.adapter.device_type,
        offscreen.adapter.driver,
        has_d32fs8,
        has_d24s8,
        selected_stencil,
        selected_stencil.texture_format(),
        base_debug,
        pose_head_diff,
        puff_head_diff
    ));
    assert!(
        report_path.is_file(),
        "capability report should exist at {}",
        report_path.display()
    );

    // No wgpu validation errors or render-pass errors were logged.
    let errors = captured_errors.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[multiphase_probe] captured ERROR log: {error}");
    }
    let fatal_errors: Vec<&String> = errors
        .iter()
        .filter(|error| {
            let lower = error.to_ascii_lowercase();
            lower.contains("validation")
                || lower.contains("wgpu")
                || lower.contains("uncaptured")
                || lower.contains("error encountered while rendering")
        })
        .collect();
    assert!(
        fatal_errors.is_empty(),
        "wgpu validation/rendering errors were logged: {fatal_errors:?}"
    );
}
