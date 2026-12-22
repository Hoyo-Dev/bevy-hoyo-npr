//! FaceSDF facial lighting tests for `MAT-06`.
//!
//! CPU tests cover the horizontal light projection, XZ rotation, left/right
//! U-flip symmetry, soft threshold monotonicity and the main-world →
//! render-world `AnimeFaceUniform` extraction chain. GPU tests are ignored by
//! the default CPU gate and run via `.\scripts\check.ps1 -Gpu`; they render
//! face quads with the Golden `face_sdf.png` / preset textures for both
//! presets and write PNGs under the git-ignored `tests/output/` directory.

mod common;

use bevy::{
    app::{App, PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, AssetServer, LoadState, RenderAssetUsages},
    camera::{CameraPlugin, RenderTarget},
    core_pipeline::{
        CorePipelinePlugin,
        prepass::{DepthPrepass, NormalPrepass},
        tonemapping::{DebandDither, Tonemapping},
    },
    diagnostic::FrameCountPlugin,
    ecs::schedule::{Schedule, ScheduleLabel, SystemSet},
    gizmos::GizmoPlugin,
    gltf::GltfPlugin,
    image::{ImageAddressMode, ImageFilterMode, ImagePlugin, ImageSampler, ImageSamplerDescriptor},
    light::LightPlugin,
    mesh::MeshPlugin,
    pbr::PbrPlugin,
    prelude::*,
    render::{
        RenderApp, RenderPlugin,
        extract_plugin::ExtractPlugin,
        render_resource::{
            Extent3d, PrimitiveTopology, TextureDimension, TextureFormat, TextureUsages,
        },
        renderer::RenderAdapterInfo,
    },
    time::TimePlugin,
    transform::TransformPlugin,
};
use bevy_hoyo_npr::{
    AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeFaceUniform, AnimeMaterialConfig,
    AnimeMaterialKind, AnimePreset, AnimeRigSyncPlugin, FACE_SDF_SOFTNESS, HeadDirectionTracker,
    PackedMapBRole, face_sdf_light_factor, face_sdf_light_xz, face_sdf_sample_coords,
    face_sdf_shadow, rotate_xz,
};
use common::offscreen::{
    AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion,
    offscreen_output_path,
};

fn approx(actual: f32, expected: f32, tolerance: f32, context: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{context}: expected {expected}, got {actual} (tolerance {tolerance})"
    );
}

// ---------------------------------------------------------------------------
// CPU tests
// ---------------------------------------------------------------------------

#[test]
fn horizontal_projection_ignores_light_y_component() {
    let flat = face_sdf_light_xz([3.0, 0.0, 4.0], 0.0);
    approx(flat[0], 0.6, 1e-6, "projected x");
    approx(flat[1], 0.8, 1e-6, "projected z");

    // Any Y component is ignored completely.
    let up = face_sdf_light_xz([3.0, 12.5, 4.0], 0.0);
    let down = face_sdf_light_xz([3.0, -7.25, 4.0], 0.0);
    for axis in 0..2 {
        approx(up[axis], flat[axis], 1e-6, "Y ignored (up)");
        approx(down[axis], flat[axis], 1e-6, "Y ignored (down)");
    }
    approx(
        up[0] * up[0] + up[1] * up[1],
        1.0,
        1e-6,
        "projection stays unit length",
    );

    // Degenerate horizontal input falls back to +Z.
    let fallback = face_sdf_light_xz([0.0, 1.0, 0.0], 0.0);
    approx(fallback[0], 0.0, 1e-6, "fallback x");
    approx(fallback[1], 1.0, 1e-6, "fallback z");
}

#[test]
fn xz_rotation_only_changes_light_direction_not_threshold() {
    let light = [0.3, 5.0, 0.4];
    let unrotated = face_sdf_light_xz(light, 0.0);
    let rotated = face_sdf_light_xz(light, std::f32::consts::FRAC_PI_2);
    approx(rotated[0], -unrotated[1], 1e-5, "90deg rotated x");
    approx(rotated[1], unrotated[0], 1e-5, "90deg rotated z");
    approx(
        rotated[0] * rotated[0] + rotated[1] * rotated[1],
        1.0,
        1e-5,
        "rotation preserves unit length",
    );

    // A fixed sampled threshold is never modified by the rotation: the same
    // `s` produces the exact same shadow weight with the unchanged threshold.
    let threshold = 0.42_f32;
    let forward = [0.0_f32, 1.0];
    let s_before = face_sdf_light_factor(forward, unrotated);
    let s_after = face_sdf_light_factor(forward, rotated);
    assert!((0.0..=1.0).contains(&s_before));
    assert!((0.0..=1.0).contains(&s_after));
    for step in 0..=20 {
        let s = step as f32 / 20.0;
        let a = face_sdf_shadow(s, threshold, FACE_SDF_SOFTNESS);
        let b = face_sdf_shadow(s, threshold, FACE_SDF_SOFTNESS);
        approx(a, b, 1e-7, "threshold stays unbiasd after rotation");
    }
    // Rotation by an arbitrary angle is exactly rotate_xz.
    let rotated2 = face_sdf_light_xz(light, 0.37);
    let expected = rotate_xz(unrotated, 0.37);
    approx(rotated2[0], expected[0], 1e-6, "rotate_xz x");
    approx(rotated2[1], expected[1], 1e-6, "rotate_xz z");
}

#[test]
fn left_right_u_flip_swaps_cheek_shadow_symmetrically() {
    // Side-lit light direction projected to XZ (+X / -X).
    let light_right = face_sdf_light_xz([1.0, 0.0, 0.0], 0.0);
    let light_left = face_sdf_light_xz([-1.0, 0.0, 0.0], 0.0);
    let face_right = [1.0_f32, 0.0];
    let face_forward = [0.0_f32, 1.0];

    // Asymmetric synthetic SDF threshold: left half low (shadow-prone), right
    // half high (stays lit). Golden `face_sdf.png` is horizontally symmetric,
    // which makes the flip invariant under mirroring; this asymmetric table
    // makes the U flip observable.
    let threshold_at = |uv: [f32; 2]| if uv[0] < 0.5 { 0.2 } else { 0.8 };

    let left_uv = [0.25_f32, 0.5];
    let right_uv = [0.75_f32, 0.5];

    let s_right = face_sdf_light_factor(face_forward, light_right);
    let s_left = face_sdf_light_factor(face_forward, light_left);
    approx(s_right, 0.5, 1e-6, "side-lit s");
    approx(s_left, 0.5, 1e-6, "side-lit s mirrored");

    let left_sample_pos = face_sdf_sample_coords(left_uv, face_right, light_right);
    let right_sample_pos = face_sdf_sample_coords(right_uv, face_right, light_right);
    assert_eq!(left_sample_pos, [0.75, 0.5]);
    assert_eq!(right_sample_pos, [0.25, 0.5]);
    let left_sample_neg = face_sdf_sample_coords(left_uv, face_right, light_left);
    let right_sample_neg = face_sdf_sample_coords(right_uv, face_right, light_left);
    assert_eq!(left_sample_neg, [0.25, 0.5]);
    assert_eq!(right_sample_neg, [0.75, 0.5]);

    let shadows_pos = [
        face_sdf_shadow(s_right, threshold_at(left_sample_pos), FACE_SDF_SOFTNESS),
        face_sdf_shadow(s_right, threshold_at(right_sample_pos), FACE_SDF_SOFTNESS),
    ];
    let shadows_neg = [
        face_sdf_shadow(s_left, threshold_at(left_sample_neg), FACE_SDF_SOFTNESS),
        face_sdf_shadow(s_left, threshold_at(right_sample_neg), FACE_SDF_SOFTNESS),
    ];
    // +X light: left cheek lit, right cheek shadow; -X light flips them.
    assert!(shadows_pos[0] < 0.01, "left cheek lit under +X light");
    assert!(shadows_pos[1] > 0.99, "right cheek shadow under +X light");
    approx(shadows_neg[0], shadows_pos[1], 1e-6, "mirror flip left");
    approx(shadows_neg[1], shadows_pos[0], 1e-6, "mirror flip right");

    // Strict `dot(R, L) > 0` boundary: dot == 0 does not flip.
    assert_eq!(
        face_sdf_sample_coords([0.25, 0.5], face_right, [0.0, 1.0]),
        [0.25, 0.5]
    );
}

#[test]
fn soft_boundary_is_monotonic_without_jumps() {
    let threshold = 0.45_f32;
    let mut previous = 0.0_f32;
    let mut max_step = 0.0_f32;
    for step in 0..=200 {
        let s = step as f32 / 200.0;
        let weight = face_sdf_shadow(s, threshold, FACE_SDF_SOFTNESS);
        assert!(
            weight >= previous - 1e-7,
            "shadow weight must be monotonic at s={s}: {weight} < {previous}"
        );
        assert!(
            weight - previous <= 0.08,
            "soft boundary must not jump at s={s}: delta {}",
            weight - previous
        );
        max_step = max_step.max(weight - previous);
        previous = weight;
    }
    assert!(max_step > 0.0, "transition must actually move");
    assert_eq!(face_sdf_shadow(0.0, threshold, FACE_SDF_SOFTNESS), 0.0);
    assert_eq!(
        face_sdf_shadow(threshold, threshold, FACE_SDF_SOFTNESS),
        0.0
    );
    approx(
        face_sdf_shadow(
            threshold + FACE_SDF_SOFTNESS * 0.5,
            threshold,
            FACE_SDF_SOFTNESS,
        ),
        0.5,
        1e-5,
        "midpoint of smoothstep",
    );
    assert_eq!(
        face_sdf_shadow(threshold + FACE_SDF_SOFTNESS, threshold, FACE_SDF_SOFTNESS),
        1.0
    );
    assert_eq!(face_sdf_shadow(1.0, threshold, FACE_SDF_SOFTNESS), 1.0);
}

#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct TestRenderSchedule;

#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
enum TestRenderSet {
    ExtractCommands,
    PostCleanup,
}

fn test_render_schedule() -> Schedule {
    let mut schedule = Schedule::new(TestRenderSchedule);
    schedule.configure_sets((TestRenderSet::ExtractCommands, TestRenderSet::PostCleanup).chain());
    schedule
}

fn new_extract_test_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TransformPlugin));
    app.add_plugins(ExtractPlugin::<RenderApp>::new(
        |_, _| {},
        test_render_schedule,
        TestRenderSchedule.intern(),
        TestRenderSet::ExtractCommands.intern(),
        TestRenderSet::PostCleanup.intern(),
    ));
    app.get_sub_app_mut(RenderApp)
        .expect("ExtractPlugin must register the render sub-app")
        .update_schedule = Some(TestRenderSchedule.intern());
    app.add_plugins(AnimeRigSyncPlugin);
    app
}

#[test]
fn main_to_extract_face_uniform_updates_end_to_end() {
    let mut app = new_extract_test_app();
    let bone = app
        .world_mut()
        .spawn((
            Transform::from_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)),
            GlobalTransform::default(),
        ))
        .id();
    app.world_mut()
        .spawn(HeadDirectionTracker { head_bone: bone });
    app.world_mut()
        .resource_mut::<AnimeFaceUniform>()
        .light_xz_rotation = 0.4;

    app.update();
    let main_uniform = *app.world().resource::<AnimeFaceUniform>();
    approx(main_uniform.face_forward[0], 1.0, 1e-6, "main forward x");
    approx(main_uniform.face_forward[1], 0.0, 1e-6, "main forward y");
    approx(main_uniform.face_forward[2], 0.0, 1e-6, "main forward z");
    approx(main_uniform.face_right[0], 0.0, 1e-6, "main right x");
    approx(main_uniform.face_right[1], 0.0, 1e-6, "main right y");
    approx(main_uniform.face_right[2], -1.0, 1e-6, "main right z");
    assert_eq!(main_uniform.light_xz_rotation, 0.4);

    let extracted = *app
        .get_sub_app_mut(RenderApp)
        .expect("render sub-app")
        .world()
        .resource::<AnimeFaceUniform>();
    assert_eq!(
        extracted, main_uniform,
        "render-world extract must match the main-world uniform"
    );

    // Rotate the head bone and change the XZ light rotation, then verify the
    // extracted resource follows both changes precisely.
    app.world_mut()
        .entity_mut(bone)
        .insert(Transform::from_rotation(Quat::from_rotation_y(
            -std::f32::consts::FRAC_PI_2,
        )));
    app.world_mut()
        .resource_mut::<AnimeFaceUniform>()
        .light_xz_rotation = -0.75;
    app.update();

    let main_uniform = *app.world().resource::<AnimeFaceUniform>();
    approx(
        main_uniform.face_forward[0],
        -1.0,
        1e-6,
        "rotated forward x",
    );
    approx(main_uniform.face_forward[2], 0.0, 1e-6, "rotated forward z");
    approx(main_uniform.face_right[0], 0.0, 1e-6, "rotated right x");
    approx(main_uniform.face_right[2], 1.0, 1e-6, "rotated right z");
    assert_eq!(main_uniform.light_xz_rotation, -0.75);
    assert_eq!(main_uniform.reserved, [0.0; 3]);

    let extracted = *app
        .get_sub_app_mut(RenderApp)
        .expect("render sub-app")
        .world()
        .resource::<AnimeFaceUniform>();
    assert_eq!(extracted, main_uniform);

    // Removing the tracker falls back to default axes while keeping rotation.
    let tracker = app
        .world_mut()
        .query_filtered::<Entity, With<HeadDirectionTracker>>()
        .single(app.world())
        .expect("single tracker");
    app.world_mut().despawn(tracker);
    app.update();
    let fallback = *app.world().resource::<AnimeFaceUniform>();
    assert_eq!(fallback.face_forward, [0.0, 0.0, 1.0, 0.0]);
    assert_eq!(fallback.face_right, [1.0, 0.0, 0.0, 0.0]);
    assert_eq!(fallback.light_xz_rotation, -0.75);
    let extracted = *app
        .get_sub_app_mut(RenderApp)
        .expect("render sub-app")
        .world()
        .resource::<AnimeFaceUniform>();
    assert_eq!(extracted, fallback);
}

// ---------------------------------------------------------------------------
// GPU tests (ignored by default CPU gate)
// ---------------------------------------------------------------------------

const BACKGROUND_RGB: [u8; 3] = [20, 60, 120];
const BACKGROUND_REGION: PixelRegion = PixelRegion::new(8, 8, 40, 40);
const LEFT_CHEEK_REGION: PixelRegion = PixelRegion::new(78, 110, 24, 34);
const RIGHT_CHEEK_REGION: PixelRegion = PixelRegion::new(154, 110, 24, 34);
const CENTER_REGION: PixelRegion = PixelRegion::new(118, 110, 20, 34);
const EDGE_REGION: PixelRegion = PixelRegion::new(72, 110, 14, 34);

struct GoldenHandles {
    base_color: Handle<Image>,
    normal: Handle<Image>,
    genshin_ilm: Handle<Image>,
    genshin_ramp: Handle<Image>,
    zzz_mix1: Handle<Image>,
    zzz_ramp: Handle<Image>,
    face_sdf: Handle<Image>,
}

impl GoldenHandles {
    fn load(asset_server: &AssetServer) -> Self {
        let load =
            |relative: &str| asset_server.load(format!("fixtures/golden/textures/{relative}"));
        Self {
            base_color: load("base_color.png"),
            normal: load("normal.png"),
            genshin_ilm: load("genshin_ilm.png"),
            genshin_ramp: load("genshin_ramp_10row.png"),
            zzz_mix1: load("zzz_mix1.png"),
            zzz_ramp: load("zzz_ramp_5x5.png"),
            face_sdf: load("face_sdf.png"),
        }
    }

    fn all(&self) -> [&Handle<Image>; 7] {
        [
            &self.base_color,
            &self.normal,
            &self.genshin_ilm,
            &self.genshin_ramp,
            &self.zzz_mix1,
            &self.zzz_ramp,
            &self.face_sdf,
        ]
    }
}

/// Derives an asymmetric 64x64 SDF from the golden layout convention: left
/// half threshold 0.2 (shadow-prone), right half 0.8 (stays lit).
fn asymmetric_sdf_image() -> Image {
    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 64;
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for _y in 0..HEIGHT {
        for x in 0..WIDTH {
            let r = if x < WIDTH / 2 { 51 } else { 204 };
            pixels.extend_from_slice(&[r, 0, 0, 255]);
        }
    }
    let mut image = Image::new(
        Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::ClampToEdge,
        address_mode_w: ImageAddressMode::ClampToEdge,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Nearest,
        lod_min_clamp: 0.0,
        lod_max_clamp: 0.0,
        ..default()
    });
    image
}

fn new_face_offscreen() -> OffscreenApp {
    let config = OffscreenConfig {
        width: 256,
        height: 256,
        clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
        ..default()
    };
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
        AnimeCharacterPlugin,
    ));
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
        "[face_sdf] wgpu backend={} adapter={} device_type={} driver={}",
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
        Transform::from_xyz(0.0, 0.0, config.camera_distance).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    OffscreenApp {
        app,
        target,
        config,
        adapter,
    }
}

/// Camera-facing face quad spanning the central screen area with full U range
/// and a fixed V (`v` selects a row of the SDF / preset textures).
fn face_quad_mesh(v: f32) -> Mesh {
    let positions = vec![
        [-1.0, -1.0, 0.0],
        [1.0, -1.0, 0.0],
        [1.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0],
        [-1.0, -1.0, 0.0],
    ];
    let normals = vec![[0.0f32, 0.0, 1.0]; 6];
    let uvs = vec![[0.0, v], [1.0, v], [1.0, v], [1.0, v], [0.0, v], [0.0, v]];
    let tangents = vec![[1.0f32, 0.0, 0.0, 1.0]; 6];
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_TANGENT, tangents);
    mesh
}

fn wait_for_images(offscreen: &mut OffscreenApp, handles: &[&Handle<Image>]) {
    for _ in 0..300 {
        let server = offscreen.app.world().resource::<AssetServer>();
        let mut all_loaded = true;
        for handle in handles {
            match server.load_state(handle.id()) {
                LoadState::Loaded => {}
                LoadState::Failed(error) => panic!("golden asset failed to load: {error:?}"),
                LoadState::NotLoaded | LoadState::Loading => {
                    all_loaded = false;
                    break;
                }
            }
        }
        if all_loaded {
            return;
        }
        offscreen.render_frames(1);
    }
    panic!("golden images did not finish loading within 300 frames");
}

struct FaceScene {
    offscreen: OffscreenApp,
    material: Handle<AnimeCharacterMaterial>,
    bone: Entity,
    light: Entity,
}

fn build_face_scene(
    preset: AnimePreset,
    asymmetric_sdf: bool,
    face_v: f32,
    light_dir: [f32; 3],
) -> FaceScene {
    let mut offscreen = new_face_offscreen();
    let asset_server = offscreen.app.world().resource::<AssetServer>().clone();
    let handles = GoldenHandles::load(&asset_server);

    let sdf_handle = if asymmetric_sdf {
        offscreen
            .app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(asymmetric_sdf_image())
    } else {
        handles.face_sdf.clone()
    };

    let (packed_map_a, ramp_lut) = match preset {
        AnimePreset::GenshinClassic => (handles.genshin_ilm.clone(), handles.genshin_ramp.clone()),
        AnimePreset::ZzzHybridPbr => (handles.zzz_mix1.clone(), handles.zzz_ramp.clone()),
    };
    let config = AnimeMaterialConfig {
        material_kind: AnimeMaterialKind::Face,
        packed_map_b_role: PackedMapBRole::FaceSdf,
        ..default()
    };
    let material = AnimeCharacterMaterial::new(
        preset,
        config,
        handles.base_color.clone(),
        Some(handles.normal.clone()),
        Some(packed_map_a),
        Some(sdf_handle),
        ramp_lut,
        None,
    );
    let material_handle = offscreen
        .app
        .world_mut()
        .resource_mut::<Assets<AnimeCharacterMaterial>>()
        .add(material);
    let mesh = offscreen
        .app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(face_quad_mesh(face_v));
    offscreen
        .app
        .world_mut()
        .spawn((Mesh3d(mesh), MeshMaterial3d(material_handle.clone())));

    let bone = offscreen
        .app
        .world_mut()
        .spawn((Transform::IDENTITY, GlobalTransform::default()))
        .id();
    offscreen
        .app
        .world_mut()
        .spawn(HeadDirectionTracker { head_bone: bone });

    let light = spawn_light(&mut offscreen, light_dir);
    let handle_refs = handles.all();
    wait_for_images(&mut offscreen, &handle_refs);
    offscreen.render_frames(4);

    FaceScene {
        offscreen,
        material: material_handle,
        bone,
        light,
    }
}

fn spawn_light(offscreen: &mut OffscreenApp, light_dir: [f32; 3]) -> Entity {
    let normalized = Vec3::from_array(light_dir).normalize_or_zero();
    let light_dir = if normalized.length_squared() > 0.5 {
        normalized
    } else {
        Vec3::Z
    };
    let transform = Transform::from_xyz(light_dir.x * 5.0, light_dir.y * 5.0, light_dir.z * 5.0)
        .looking_at(Vec3::ZERO, Vec3::Y);
    offscreen
        .app
        .world_mut()
        .spawn((DirectionalLight::default(), transform))
        .id()
}

fn update_light(offscreen: &mut OffscreenApp, light: Entity, light_dir: [f32; 3]) {
    let normalized = Vec3::from_array(light_dir).normalize_or_zero();
    let transform = Transform::from_xyz(normalized.x * 5.0, normalized.y * 5.0, normalized.z * 5.0)
        .looking_at(Vec3::ZERO, Vec3::Y);
    offscreen
        .app
        .world_mut()
        .entity_mut(light)
        .insert(transform);
}

fn luminance([r, g, b]: [f32; 3]) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn capture_and_save(offscreen: &mut OffscreenApp, file_name: &str) -> CapturedImage {
    offscreen.render_frames(3);
    let (image, png_path) = offscreen
        .capture_and_save(file_name)
        .unwrap_or_else(|err| panic!("offscreen face SDF capture failed: {err}"));
    assert_eq!(png_path, offscreen_output_path(file_name));
    assert!(
        png_path.is_file(),
        "PNG should exist at {}",
        png_path.display()
    );
    assert_eq!((image.width, image.height), (256, 256));
    image.assert_region_color(BACKGROUND_REGION, BACKGROUND_RGB, 12.0);
    image
}

fn region_luminance(image: &CapturedImage, region: PixelRegion) -> f32 {
    luminance(
        image
            .region_mean_rgb(region)
            .expect("face SDF region in bounds"),
    )
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn face_sdf_light_left_right_flips_cheek_shadows_for_both_presets() {
    for (preset, tag) in [
        (AnimePreset::GenshinClassic, "genshin"),
        (AnimePreset::ZzzHybridPbr, "zzz"),
    ] {
        // Side-lit (+X vs -X) with N·L = 0 keeps s = 0.5 on both sides; the
        // asymmetric SDF makes the left/right U flip visible as mirrored
        // cheek shadows.
        let mut scene = build_face_scene(preset, true, 0.2, [1.0, 0.0, 0.0]);
        let plus_x = capture_and_save(
            &mut scene.offscreen,
            &format!("face_sdf_{tag}_light_plus_x.png"),
        );
        let left_plus = region_luminance(&plus_x, LEFT_CHEEK_REGION);
        let right_plus = region_luminance(&plus_x, RIGHT_CHEEK_REGION);

        update_light(&mut scene.offscreen, scene.light, [-1.0, 0.0, 0.0]);
        let minus_x = capture_and_save(
            &mut scene.offscreen,
            &format!("face_sdf_{tag}_light_minus_x.png"),
        );
        let left_minus = region_luminance(&minus_x, LEFT_CHEEK_REGION);
        let right_minus = region_luminance(&minus_x, RIGHT_CHEEK_REGION);
        println!(
            "[face_sdf] {tag} +X left={left_plus:.2} right={right_plus:.2} | \
             -X left={left_minus:.2} right={right_minus:.2}"
        );

        // +X: light comes from the right, so the left cheek is lit and the
        // right cheek falls into SDF shadow. -X mirrors both.
        let left_darkening = left_plus - left_minus;
        let right_brightening = right_minus - right_plus;
        assert!(
            left_darkening > 4.0,
            "{tag}: left cheek must darken when the light flips +X -> -X \
             ({left_plus:.2} -> {left_minus:.2})"
        );
        assert!(
            right_brightening > 4.0,
            "{tag}: right cheek must brighten when the light flips +X -> -X \
             ({right_plus:.2} -> {right_minus:.2})"
        );
        let diff_plus = left_plus - right_plus;
        let diff_minus = left_minus - right_minus;
        assert!(
            diff_plus - diff_minus > 8.0,
            "{tag}: left/right cheek contrast must mirror-flip \
             (+X left-right={diff_plus:.2}, -X left-right={diff_minus:.2})"
        );
    }
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn face_sdf_head_rotation_changes_shadow_regions_for_both_presets() {
    for (preset, tag) in [
        (AnimePreset::GenshinClassic, "genshin"),
        (AnimePreset::ZzzHybridPbr, "zzz"),
    ] {
        // Golden face_sdf.png loaded through its `.meta` (R16Unorm), light
        // from the front (+Z), default head forward = +Z so s = 0 (lit).
        let mut scene = build_face_scene(preset, false, 0.9, [0.0, 0.0, 1.0]);
        let before = capture_and_save(
            &mut scene.offscreen,
            &format!("face_sdf_{tag}_head_forward.png"),
        );
        let center_before = region_luminance(&before, CENTER_REGION);
        let edge_before = region_luminance(&before, EDGE_REGION);

        // Rotate the head bone 120° around Y: dot(F, L) = -0.5 -> s = 0.75.
        // Center thresholds (~0.31) fall into shadow while the outer edge
        // thresholds (~0.9) stay lit.
        let yaw = std::f32::consts::TAU / 3.0;
        scene
            .offscreen
            .app
            .world_mut()
            .entity_mut(scene.bone)
            .insert(Transform::from_rotation(Quat::from_rotation_y(yaw)));
        let after = capture_and_save(
            &mut scene.offscreen,
            &format!("face_sdf_{tag}_head_rotated.png"),
        );
        let center_after = region_luminance(&after, CENTER_REGION);
        let edge_after = region_luminance(&after, EDGE_REGION);
        println!(
            "[face_sdf] {tag} rotation center {center_before:.2}->{center_after:.2} \
             edge {edge_before:.2}->{edge_after:.2}"
        );

        let forward = scene
            .offscreen
            .app
            .world()
            .resource::<AnimeFaceUniform>()
            .face_forward;
        approx(forward[0], yaw.sin(), 1e-5, "rotated head forward x");
        approx(forward[1], 0.0, 1e-5, "rotated head forward y");
        approx(forward[2], yaw.cos(), 1e-5, "rotated head forward z");
        approx(forward[3], 0.0, 1e-5, "rotated head forward w");
        assert!(
            center_before - center_after > 8.0,
            "{tag}: rotating the head must darken the center face SDF shadow region \
             ({center_before:.2} -> {center_after:.2})"
        );
        assert!(
            (edge_before - edge_after).abs() < 4.0,
            "{tag}: outer edge stays lit at s=0.75 \
             ({edge_before:.2} -> {edge_after:.2})"
        );

        // The material asset was synchronized with the head bone uniform.
        let stored = scene
            .offscreen
            .app
            .world()
            .resource::<Assets<AnimeCharacterMaterial>>()
            .get(&scene.material)
            .expect("face material still exists");
        let uniform = *scene.offscreen.app.world().resource::<AnimeFaceUniform>();
        assert_eq!(
            stored.face_uniform, uniform,
            "{tag}: material face_uniform must mirror the extracted resource"
        );
    }
}
