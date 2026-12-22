//! `OUT-03` `AnimeOutlinePhase` custom phase verification.
//!
//! CPU tests cover standalone plugin registration under `MinimalPlugins` and
//! the pure extraction filter (`AnimeOutline` marker + `AnimeOutlineSettings.
//! enabled`). The ignored GPU test mounts [`AnimeOutlinePlugin`] directly,
//! loads `assets/fixtures/golden/meshes/rigged_morph.gltf` through
//! [`AnimeAssetPlugin`], and verifies that the post-`MainPass` outline phase:
//! - draws visible debug-color pixels that follow a rotated `Head` joint and
//!   the `puff` morph target;
//! - ignores unmarked meshes and meshes whose `AnimeOutlineSettings.enabled`
//!   is `false`;
//! - renders with zero wgpu validation errors and saves PNGs under
//!   `tests/output/`.

mod common;

use std::{
    borrow::Cow,
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use bevy::prelude::ChildOf;
use bevy::{
    app::{PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, AssetServer, LoadState, RenderAssetUsages},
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
    mesh::{Indices, Mesh3d, MeshPlugin, morph::MeshMorphWeights, skinning::SkinnedMesh},
    pbr::{MeshMaterial3d, PbrPlugin, StandardMaterial},
    prelude::*,
    render::{
        RenderPlugin,
        render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages},
        renderer::RenderAdapterInfo,
    },
    time::TimePlugin,
    transform::TransformPlugin,
    world_serialization::WorldAsset,
};
use bevy_hoyo_npr::{
    ANIME_OUTLINE_DEBUG_COLOR_GENSHIN, ANIME_OUTLINE_DEBUG_COLOR_ZZZ, ANIME_OUTLINE_SHADER_PATH,
    ANIME_OUTLINE_SMOOTH_NORMAL_SHADER_DEF, AnimeAssetPlugin, AnimeCharacterMaterial,
    AnimeMaterialConfig, AnimeMaterialPlugin, AnimeOutline, AnimeOutlinePlugin,
    AnimeOutlineSettings, AnimePreset, AnimeRenderSet, anime_outline_entity_selected,
    anime_outline_settings_enabled, anime_outline_smooth_normal_format, genshin_outline_color,
    smooth_normal_attribute,
};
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

#[test]
fn anime_outline_plugin_builds_with_minimal_plugins() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AnimeOutlinePlugin));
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
    app.update();

    let settings = AnimeOutlineSettings::default();
    assert!(settings.enabled);
    assert!(anime_outline_settings_enabled(None));
    assert!(anime_outline_settings_enabled(Some(&settings)));

    let disabled = AnimeOutlineSettings {
        enabled: false,
        ..AnimeOutlineSettings::default()
    };
    assert!(!anime_outline_settings_enabled(Some(&disabled)));

    // Marker + visibility + settings filter used by extraction.
    assert!(anime_outline_entity_selected(true, true, None));
    assert!(anime_outline_entity_selected(true, true, Some(&settings)));
    assert!(!anime_outline_entity_selected(true, true, Some(&disabled)));
    assert!(!anime_outline_entity_selected(false, true, None));
    assert!(!anime_outline_entity_selected(true, false, None));

    // Frozen shader/attribute metadata stays in sync with the asset contract.
    assert_eq!(
        ANIME_OUTLINE_SHADER_PATH,
        "embedded://bevy_hoyo_npr/shaders/anime_outline.wesl"
    );
    assert_eq!(ANIME_OUTLINE_SMOOTH_NORMAL_SHADER_DEF, "HAS_SMOOTH_NORMAL");
    assert_eq!(
        anime_outline_smooth_normal_format(),
        smooth_normal_attribute().format
    );
    assert_eq!(ANIME_OUTLINE_DEBUG_COLOR_GENSHIN, [1.0, 0.0, 1.0, 1.0]);
    assert_eq!(ANIME_OUTLINE_DEBUG_COLOR_ZZZ, [0.0, 1.0, 1.0, 1.0]);
}

/// Builds a headless offscreen harness with [`AnimeAssetPlugin`] (so the glTF
/// loader recognizes `_SMOOTH_NORMAL`) and [`AnimeOutlinePlugin`] installed
/// before plugin finish (mirrors `OffscreenApp::new`).
fn new_outline_offscreen(config: OffscreenConfig) -> OffscreenApp {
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
    app.add_plugins((
        AnimeAssetPlugin,
        AnimeMaterialPlugin,
        AnimeOutlinePlugin,
        ScheduleRunnerPlugin::run_once(),
    ));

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

fn linear_to_srgb_channel(value: f32) -> u8 {
    let clamped = value.clamp(0.0, 1.0);
    let encoded = if clamped <= 0.003_130_8 {
        clamped * 12.92
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

fn expected_genshin_zone0_outline_bytes() -> [u8; 3] {
    let color = genshin_outline_color([1.0, 1.0, 1.0, 0.1]);
    [
        linear_to_srgb_channel(color[0]),
        linear_to_srgb_channel(color[1]),
        linear_to_srgb_channel(color[2]),
    ]
}

/// Matches the production Genshin zone-0 outline color after sRGB encoding.
fn is_debug_magenta(pixel: [u8; 4]) -> bool {
    let expected = expected_genshin_zone0_outline_bytes();
    (0..3).all(|channel| pixel[channel].abs_diff(expected[channel]) <= 18)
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

/// Derives a double-sided mesh from a single-sided glTF card while preserving
/// every vertex attribute, skin weight and morph target. `Face::Front` culls
/// front faces, so the fixture's single-sided cards need reverse-wound
/// triangles to show their back-face outline shell to the camera.
fn make_double_sided(mesh: &Mesh) -> Mesh {
    let mut out = mesh.clone();
    let indices: Vec<u32> = mesh
        .indices()
        .expect("rigged_morph primitive must have indices")
        .iter()
        .map(|index| index as u32)
        .collect();
    let mut doubled = Vec::with_capacity(indices.len() * 2);
    let (triangles, _) = indices.as_chunks::<3>();
    for triangle in triangles {
        doubled.extend_from_slice(triangle);
    }
    for triangle in triangles {
        doubled.extend_from_slice(&[triangle[0], triangle[2], triangle[1]]);
    }
    out.insert_indices(Indices::U32(doubled));
    out
}

fn write_capability_report(lines: &str) -> PathBuf {
    let path = offscreen_output_path("outline_phase_report.txt");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create tests/output directory");
    }
    fs::write(&path, lines).expect("write outline capability report");
    path
}

const OUTLINE_SHADER_ROOT_MODULE: &str = "bevy_hoyo_npr::shaders::anime_outline";

struct OutlineShaderSources {
    sources: HashMap<String, String>,
}

impl Resolver for OutlineShaderSources {
    fn resolve_source<'a>(&'a self, path: &ModulePath) -> Result<Cow<'a, str>, ResolveError> {
        let key = match &path.origin {
            PathOrigin::Package(package) => {
                let canonical = package.rsplit('/').next().unwrap_or(package.as_str());
                if canonical == "constants" {
                    return Ok(Cow::Borrowed(
                        "const MATERIAL_BIND_GROUP = 3;\n\
                         const MAX_DIRECTIONAL_LIGHTS = 10;\n\
                         const MAX_CASCADES_PER_LIGHT = 4;\n\
                         const MAX_RECT_LIGHTS = 8;\n",
                    ));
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

fn outline_shader_sources() -> Result<&'static OutlineShaderSources, String> {
    static SOURCES: OnceLock<Result<OutlineShaderSources, String>> = OnceLock::new();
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
                    let crate_shader_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("src")
                        .join("shaders");
                    collect_wesl_sources(&crate_shader_dir, "bevy_hoyo_npr::shaders", &mut sources);
                    return Ok(OutlineShaderSources { sources });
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

fn compile_and_validate_outline_shader(defs: &[&str]) {
    let sources = outline_shader_sources().unwrap_or_else(|err| panic!("{err}"));
    let module_path: ModulePath = OUTLINE_SHADER_ROOT_MODULE
        .parse()
        .expect("outline shader module path must parse");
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
            "WESL compilation failed for anime_outline.wesl with defs {defs:?}: {}",
            error.diagnostic().render_plain()
        )
    });
    let wgsl = compiled.to_string();
    assert!(wgsl.contains("fn vertex"));
    assert!(wgsl.contains("fn fragment"));
    let module = naga::front::wgsl::parse_str(&wgsl).unwrap_or_else(|error| {
        panic!("naga WGSL parse failed for outline shader with defs {defs:?}: {error:?}\n{wgsl}")
    });
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    if let Err(error) = validator.validate(&module) {
        panic!("naga validation failed for outline shader with defs {defs:?}: {error:?}\n{wgsl}");
    }
}

#[test]
fn outline_phase_wesl_compiles_for_preset_and_skin_morph_defs() {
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
    for preset in ["PRESET_GENSHIN", "PRESET_ZZZ"] {
        for extra in [
            &[][..],
            &["SKINNED"][..],
            &["MORPH_TARGETS"][..],
            &["SKINNED", "MORPH_TARGETS"][..],
        ] {
            let mut defs = FULL_ATTRS.to_vec();
            defs.push(ANIME_OUTLINE_SMOOTH_NORMAL_SHADER_DEF);
            defs.push(preset);
            defs.extend_from_slice(extra);
            compile_and_validate_outline_shader(&defs);
        }
    }
    // Missing `_SMOOTH_NORMAL` safely falls back to `NORMAL`.
    let mut no_smooth = FULL_ATTRS.to_vec();
    no_smooth.push("PRESET_GENSHIN");
    compile_and_validate_outline_shader(&no_smooth);
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_outline_phase_renders_marked_meshes_and_follows_skin_morph() {
    let captured_errors = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured_errors.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut offscreen = new_outline_offscreen(OffscreenConfig {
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

    // Create double-sided outline copies for `Face::Front` culling while
    // preserving all vertex attributes and morph data.
    let mesh_handles: Vec<(&str, Handle<Mesh>)> = {
        let world = offscreen.app.world_mut();
        let doubled_meshes: Vec<(&str, Mesh)> = {
            let source_meshes = world.resource::<Assets<Mesh>>();
            mesh_handles
                .iter()
                .map(|(part_name, handle)| {
                    let source = source_meshes
                        .get(handle)
                        .unwrap_or_else(|| panic!("missing mesh asset for {part_name}"));
                    (*part_name, make_double_sided(source))
                })
                .collect()
        };
        let mut added = Vec::with_capacity(doubled_meshes.len());
        for (part_name, mesh) in doubled_meshes {
            let handle = world.resource_mut::<Assets<Mesh>>().add(mesh);
            added.push((part_name, handle));
        }
        added
    };

    let (head_joint, face_entity, marked_entities) = {
        let world = offscreen.app.world_mut();
        let solid_image = |bytes: [u8; 4], format: TextureFormat| {
            Image::new(
                Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                bytes.to_vec(),
                format,
                RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
            )
        };
        let (base_color, packed_map_a, ramp_lut) = {
            let mut images = world.resource_mut::<Assets<Image>>();
            let base_color = images.add(solid_image(
                [255, 255, 255, 255],
                TextureFormat::Rgba8UnormSrgb,
            ));
            // LightMap.a = 26/255 ≈ 0.102 selects Genshin outline zone 0.
            let packed_map_a =
                images.add(solid_image([255, 255, 255, 26], TextureFormat::Rgba8Unorm));
            let ramp_lut = images.add(solid_image([255, 255, 255, 255], TextureFormat::Rgba8Unorm));
            (base_color, packed_map_a, ramp_lut)
        };
        let character_material = world.resource_mut::<Assets<AnimeCharacterMaterial>>().add(
            AnimeCharacterMaterial::new(
                AnimePreset::GenshinClassic,
                AnimeMaterialConfig::default(),
                base_color,
                None,
                Some(packed_map_a),
                None,
                ramp_lut,
                None,
            ),
        );
        let eyes_material =
            world
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial {
                    base_color: Color::srgb_u8(250, 230, 30),
                    unlit: true,
                    ..StandardMaterial::default()
                });
        let root_joint = world.spawn((Transform::IDENTITY, Name::new("Root"))).id();
        let head_joint = world
            .spawn((
                Transform::from_xyz(0.0, rigged_morph::HEAD_PIVOT_Y, 0.0),
                Name::new("Head"),
                ChildOf(root_joint),
            ))
            .id();
        let mut face_entity: Option<Entity> = None;
        let mut marked_entities = Vec::new();
        for (part_name, mesh_handle) in mesh_handles.into_iter() {
            let is_outlined = part_name != "eyes";
            let mut entity = world.spawn((
                Mesh3d(mesh_handle),
                SkinnedMesh {
                    inverse_bindposes: inverse_bindposes_handle.clone(),
                    joints: vec![root_joint, head_joint],
                },
                Transform::IDENTITY,
                Visibility::Visible,
                NoFrustumCulling,
                Name::new(format!("Outline{part_name}")),
            ));
            if is_outlined {
                entity.insert((
                    MeshMaterial3d(character_material.clone()),
                    AnimeOutline,
                    AnimeOutlineSettings {
                        width: 4.0,
                        ..AnimeOutlineSettings::default()
                    },
                ));
            } else {
                entity.insert(MeshMaterial3d(eyes_material.clone()));
            }
            if part_name == "face" {
                entity.insert(MeshMorphWeights::Value { weights: vec![0.0] });
                face_entity = Some(entity.id());
            }
            // Fixture markers: body/face/hair carry AnimeOutline, eyes does not.
            if is_outlined {
                marked_entities.push(entity.id());
            }
        }
        (
            head_joint,
            face_entity.expect("face primitive must have been spawned"),
            marked_entities,
        )
    };

    let full_region = PixelRegion::full(256, 256);
    let background_region = PixelRegion::new(4, 4, 20, 20);
    let head_region = PixelRegion::new(24, 8, 208, 130);
    let body_region = PixelRegion::new(8, 140, 240, 112);

    // 1. Bind-pose baseline.
    let (base_image, base_path) = offscreen
        .capture_and_save("outline_phase_base.png")
        .expect("baseline outline phase render should succeed");
    assert_eq!(base_path, offscreen_output_path("outline_phase_base.png"));
    let base_debug = count_debug_pixels(&base_image, full_region);
    let base_head_debug = count_debug_pixels(&base_image, head_region);
    let base_body_debug = count_debug_pixels(&base_image, body_region);
    let base_background_debug = count_debug_pixels(&base_image, background_region);
    println!(
        "[outline_phase] base debug pixels: full={base_debug} head={base_head_debug} body={base_body_debug} background={base_background_debug}"
    );
    assert!(
        base_debug > 300,
        "AnimeOutlinePhase must draw visible debug pixels, got {base_debug}"
    );
    assert!(
        base_head_debug > 80 && base_body_debug > 80,
        "outline debug pixels must cover skinned character parts (head={base_head_debug}, body={base_body_debug})"
    );
    assert_eq!(
        base_background_debug, 0,
        "outline phase must not draw background pixels"
    );

    // The unmarked `eyes` mesh is a StandardMaterial control in front of the
    // face. Its center pixel must remain yellow, not overwritten by a debug
    // outline shell from the unmarked mesh.
    let eye_center = base_image
        .pixel(128, 88)
        .expect("eye center pixel must be in bounds");
    println!("[outline_phase] unmarked eyes center pixel={eye_center:?}");
    assert!(
        !is_debug_magenta(eye_center),
        "unmarked StandardMaterial mesh must not receive outline debug color, pixel={eye_center:?}"
    );
    assert!(
        eye_center[0] >= 180 && eye_center[1] >= 160 && eye_center[2] <= 120,
        "unmarked eyes should keep their yellow StandardMaterial color, pixel={eye_center:?}"
    );

    // 2. Rotate the Head joint: skinned outline pixels must follow.
    {
        let world = offscreen.app.world_mut();
        let mut head_mut = world.entity_mut(head_joint);
        head_mut
            .get_mut::<Transform>()
            .expect("Head joint Transform")
            .rotation = Quat::from_rotation_z(0.6);
    }
    let (pose_image, pose_path) = offscreen
        .capture_and_save("outline_phase_head_pose.png")
        .expect("Head-pose outline phase render should succeed");
    assert_eq!(
        pose_path,
        offscreen_output_path("outline_phase_head_pose.png")
    );
    let pose_debug = count_debug_pixels(&pose_image, full_region);
    let pose_head_diff = count_debug_mask_diff(&base_image, &pose_image, head_region);
    let pose_body_diff = count_debug_mask_diff(&base_image, &pose_image, body_region);
    println!(
        "[outline_phase] Head pose debug pixels={pose_debug} head mask diff={pose_head_diff} body mask diff={pose_body_diff}"
    );
    assert!(
        pose_debug > 300,
        "outline phase must keep drawing after Head bone rotation, got {pose_debug}"
    );
    assert!(
        pose_head_diff > 300,
        "rotating Head must move the skinned outline pixels in the head region, diff={pose_head_diff}"
    );
    assert!(
        pose_body_diff <= 50,
        "Root-weighted body outline pixels must not move when only Head rotates, diff={pose_body_diff}"
    );

    // 3. Reset Head and set the puff morph weight to 1.0: morphed outline
    //    pixels must follow the deformation.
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
        .capture_and_save("outline_phase_puff.png")
        .expect("puff-morph outline phase render should succeed");
    assert_eq!(puff_path, offscreen_output_path("outline_phase_puff.png"));
    let puff_debug = count_debug_pixels(&puff_image, full_region);
    let puff_head_diff = count_debug_mask_diff(&base_image, &puff_image, head_region);
    let puff_body_diff = count_debug_mask_diff(&base_image, &puff_image, body_region);
    println!(
        "[outline_phase] puff morph debug pixels={puff_debug} head mask diff={puff_head_diff} body mask diff={puff_body_diff}"
    );
    assert!(
        puff_debug > 300,
        "outline phase must keep drawing with puff morph active, got {puff_debug}"
    );
    assert!(
        puff_head_diff > 300,
        "puff morph weight 1.0 must move the morphed outline pixels, diff={puff_head_diff}"
    );
    assert!(
        puff_body_diff <= 50,
        "body outline pixels must not move when only the face morph changes, diff={puff_body_diff}"
    );

    // 4. Disable every marked entity through AnimeOutlineSettings.enabled:
    //    nothing should be queued into the outline phase.
    {
        let world = offscreen.app.world_mut();
        for entity in &marked_entities {
            world.entity_mut(*entity).insert(AnimeOutlineSettings {
                enabled: false,
                ..AnimeOutlineSettings::default()
            });
        }
    }
    let (disabled_image, disabled_path) = offscreen
        .capture_and_save("outline_phase_disabled.png")
        .expect("disabled outline phase render should succeed");
    assert_eq!(
        disabled_path,
        offscreen_output_path("outline_phase_disabled.png")
    );
    let disabled_debug = count_debug_pixels(&disabled_image, full_region);
    println!("[outline_phase] disabled settings debug pixels={disabled_debug}");
    assert_eq!(
        disabled_debug, 0,
        "AnimeOutlineSettings.enabled = false meshes must not be queued, got {disabled_debug} debug pixels"
    );

    // Saved PNG artifacts round-trip and retain the expected pixels.
    let reloaded_base = load_png(&base_path).expect("baseline outline PNG should reload");
    assert_eq!((reloaded_base.width, reloaded_base.height), (256, 256));
    assert!(
        count_debug_pixels(&reloaded_base, full_region) > 300,
        "saved baseline PNG must show production Genshin outline pixels"
    );
    load_png(&pose_path).expect("Head-pose outline PNG should reload");
    load_png(&puff_path).expect("puff-morph outline PNG should reload");
    load_png(&disabled_path).expect("disabled outline PNG should reload");

    let report_path = write_capability_report(&format!(
        "backend={}\nadapter={}\nbase_debug_pixels={}\npose_head_mask_diff={}\npuff_head_mask_diff={}\ndisabled_debug_pixels={}\n",
        offscreen.adapter.backend,
        offscreen.adapter.adapter,
        base_debug,
        pose_head_diff,
        puff_head_diff,
        disabled_debug
    ));
    assert!(report_path.is_file());

    // No wgpu validation errors or render-pass errors were logged.
    let errors = captured_errors.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[outline_phase] captured ERROR log: {error}");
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
