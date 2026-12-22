//! Offscreen GPU probe for `AnimeCharacterMaterial` (FND-06).
//!
//! Ignored by the default CPU gate; run with `.\scripts\check.ps1 -Gpu`.
//! Renders the GenshinClassic and ZzzHybridPbr probe scenes with the Golden
//! fixture textures, `DepthPrepass`, `NormalPrepass`, `Msaa::Off` and
//! `Tonemapping::Linear`, saves PNGs under `tests/output/`, and asserts the
//! sampled probe pixel color.

mod common;

use std::fs;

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
    gizmos::GizmoPlugin,
    gltf::GltfPlugin,
    image::{ImageAddressMode, ImageFilterMode, ImagePlugin, ImageSampler, ImageSamplerDescriptor},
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
};
use bevy_hoyo_npr::{
    AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeMaterialConfig, AnimeMaterialKey,
    AnimeMaterialKind, AnimePreset, PackedMapBRole,
};
use common::{
    golden_gen::{golden_root, png::decode_png},
    offscreen::{
        AdapterSnapshot, OffscreenApp, OffscreenConfig, PixelRegion, load_png,
        offscreen_output_path,
    },
};

const BACKGROUND_RGB: [u8; 3] = [20, 60, 120];
const COLOR_TOLERANCE: f32 = 5.0;
const BACKGROUND_REGION: PixelRegion = PixelRegion::new(8, 8, 40, 40);
const OBJECT_REGION: PixelRegion = PixelRegion::new(118, 118, 20, 20);

/// Builds the headless offscreen harness with [`AnimeCharacterPlugin`] installed
/// before plugin finish (mirrors `OffscreenApp::new` plus the character plugin).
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
        "[material_probe] wgpu backend={} adapter={} device_type={} driver={}",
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

/// Assembles the four 64x64 Golden MatCap layers into one `Texture2DArray`.
fn load_matcap_array_image() -> Image {
    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 64;
    const LAYERS: u32 = 4;
    let root = golden_root();
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * LAYERS * 4) as usize);
    for layer in 0..LAYERS {
        let path = root.join(format!("textures/matcap/layer_{layer:02}.png"));
        let bytes = fs::read(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        let decoded = decode_png(&bytes).expect("golden matcap layer must decode as PNG");
        assert_eq!((decoded.width, decoded.height), (WIDTH, HEIGHT));
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                pixels.extend_from_slice(&decoded.rgba8_pixel(x, y));
            }
        }
    }

    let mut image = Image::new(
        Extent3d {
            width: WIDTH,
            height: HEIGHT,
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

fn srgb_to_linear(channel: u8) -> f32 {
    let value = f32::from(channel) / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(value: f32) -> f32 {
    let clamped = value.clamp(0.0, 1.0);
    if clamped <= 0.003_130_8 {
        clamped * 12.92
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    }
}

/// Expected probe color: base_color texel (16,16) (sRGB) multiplied by the
/// chosen Ramp tail (quiet) row0 column128 (linear), encoded back to sRGB.
fn expected_probe_rgb(preset: AnimePreset) -> [u8; 3] {
    let root = golden_root();
    let base_bytes = fs::read(root.join("textures/base_color.png")).expect("read base_color");
    let base_png = decode_png(&base_bytes).expect("decode base_color");
    let base = base_png.rgba8_pixel(16, 16);

    let ramp_name = match preset {
        AnimePreset::GenshinClassic => "genshin_ramp_10row.png",
        AnimePreset::ZzzHybridPbr => "zzz_ramp_5x5.png",
    };
    let ramp_bytes = fs::read(root.join("textures").join(ramp_name)).expect("read ramp lut");
    let ramp_png = decode_png(&ramp_bytes).expect("decode ramp lut");
    let ramp = ramp_png.rgba8_pixel(128, 0);

    let mut expected = [0u8; 3];
    for channel in 0..3 {
        let linear = srgb_to_linear(base[channel]) * (f32::from(ramp[channel]) / 255.0);
        expected[channel] = (linear_to_srgb(linear) * 255.0).round() as u8;
    }
    expected
}

struct GoldenHandles {
    base_color: Handle<Image>,
    normal: Handle<Image>,
    genshin_ilm: Handle<Image>,
    zzz_mix1: Handle<Image>,
    genshin_ramp: Handle<Image>,
    zzz_ramp: Handle<Image>,
    face_sdf: Handle<Image>,
    zzz_mix0: Handle<Image>,
}

impl GoldenHandles {
    fn load(asset_server: &AssetServer) -> Self {
        let load =
            |relative: &str| asset_server.load(format!("fixtures/golden/textures/{relative}"));
        Self {
            base_color: load("base_color.png"),
            normal: load("normal.png"),
            genshin_ilm: load("genshin_ilm.png"),
            zzz_mix1: load("zzz_mix1.png"),
            genshin_ramp: load("genshin_ramp_10row.png"),
            zzz_ramp: load("zzz_ramp_5x5.png"),
            face_sdf: load("face_sdf.png"),
            zzz_mix0: load("zzz_mix0.png"),
        }
    }

    fn all(&self) -> [&Handle<Image>; 8] {
        [
            &self.base_color,
            &self.normal,
            &self.genshin_ilm,
            &self.zzz_mix1,
            &self.genshin_ramp,
            &self.zzz_ramp,
            &self.face_sdf,
            &self.zzz_mix0,
        ]
    }
}

fn wait_for_images(offscreen: &mut OffscreenApp, handles: &[&Handle<Image>]) {
    for _ in 0..300 {
        let server = offscreen.app.world().resource::<AssetServer>();
        let mut all_loaded = true;
        for handle in handles {
            match server.load_state(handle.id()) {
                LoadState::Loaded => {}
                LoadState::Failed(error) => {
                    panic!("golden asset failed to load: {error:?}");
                }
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

fn probe_material(
    preset: AnimePreset,
    handles: &GoldenHandles,
    matcap_array: Option<Handle<Image>>,
) -> AnimeCharacterMaterial {
    match preset {
        AnimePreset::GenshinClassic => {
            let mut config = AnimeMaterialConfig {
                material_kind: AnimeMaterialKind::Face,
                packed_map_b_role: PackedMapBRole::FaceSdf,
                ..Default::default()
            };
            config.matcap_layers = 4;
            AnimeCharacterMaterial::new(
                preset,
                config,
                handles.base_color.clone(),
                Some(handles.normal.clone()),
                Some(handles.genshin_ilm.clone()),
                Some(handles.face_sdf.clone()),
                handles.genshin_ramp.clone(),
                None,
            )
        }
        AnimePreset::ZzzHybridPbr => {
            let config = AnimeMaterialConfig {
                material_kind: AnimeMaterialKind::Body,
                packed_map_b_role: PackedMapBRole::Mix0,
                ..Default::default()
            };
            AnimeCharacterMaterial::new(
                preset,
                config,
                handles.base_color.clone(),
                Some(handles.normal.clone()),
                Some(handles.zzz_mix1.clone()),
                Some(handles.zzz_mix0.clone()),
                handles.zzz_ramp.clone(),
                matcap_array,
            )
        }
    }
}

fn run_material_probe(preset: AnimePreset, file_name: &str) -> [u8; 3] {
    let expected = expected_probe_rgb(preset);
    let mut offscreen = new_probe_offscreen(OffscreenConfig {
        width: 256,
        height: 256,
        clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
        ..default()
    });

    let asset_server = offscreen.app.world().resource::<AssetServer>().clone();
    let handles = GoldenHandles::load(&asset_server);
    let matcap_array = match preset {
        AnimePreset::ZzzHybridPbr => Some(
            offscreen
                .app
                .world_mut()
                .resource_mut::<Assets<Image>>()
                .add(load_matcap_array_image()),
        ),
        AnimePreset::GenshinClassic => None,
    };

    let material = probe_material(preset, &handles, matcap_array);
    let key = AnimeMaterialKey::from(&material);
    println!(
        "[material_probe] preset={preset:?} key=0x{:02x} shader_defs={:?}",
        key.bits(),
        key.shader_def_names().collect::<Vec<_>>()
    );
    assert!(
        key.contains(AnimeMaterialKey::HAS_NORMAL_MAP),
        "probe material must bind the normal slot"
    );
    match preset {
        AnimePreset::GenshinClassic => {
            assert!(key.contains(AnimeMaterialKey::GENSHIN_CLASSIC));
            assert!(key.contains(AnimeMaterialKey::FACE_SDF_ENABLED));
            assert!(!key.contains(AnimeMaterialKey::HAS_MATCAP_ARRAY));
        }
        AnimePreset::ZzzHybridPbr => {
            assert!(key.contains(AnimeMaterialKey::ZZZ_HYBRID_PBR));
            assert!(key.contains(AnimeMaterialKey::HAS_MATCAP_ARRAY));
        }
    }

    let material_handle = offscreen
        .app
        .world_mut()
        .resource_mut::<Assets<AnimeCharacterMaterial>>()
        .add(material);
    let mesh = offscreen
        .app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(Cuboid::new(2.0, 2.0, 2.0));
    offscreen
        .app
        .world_mut()
        .spawn((Mesh3d(mesh), MeshMaterial3d(material_handle)));

    let handles_all = handles.all();
    wait_for_images(&mut offscreen, &handles_all);
    // Give bind groups and pipelines a few frames to prepare after load.
    offscreen.render_frames(4);

    let (image, png_path) = offscreen
        .capture_and_save(file_name)
        .unwrap_or_else(|err| panic!("offscreen material probe capture failed: {err}"));

    let expected_path = offscreen_output_path(file_name);
    assert_eq!(png_path, expected_path);
    assert!(
        png_path.is_file(),
        "PNG should exist at {}",
        png_path.display()
    );
    assert_eq!((image.width, image.height), (256, 256));

    let background = image
        .region_mean_rgb(BACKGROUND_REGION)
        .expect("background region in bounds");
    let object = image
        .region_mean_rgb(OBJECT_REGION)
        .expect("object region in bounds");
    println!(
        "[material_probe] {file_name}: expected RGB = {expected:?}, object mean = {object:?}, background mean = {background:?}"
    );

    image.assert_region_color(BACKGROUND_REGION, BACKGROUND_RGB, 12.0);
    image.assert_region_color(OBJECT_REGION, expected, COLOR_TOLERANCE);

    let reloaded = load_png(&png_path).expect("saved probe PNG should reload");
    reloaded.assert_region_color(OBJECT_REGION, expected, COLOR_TOLERANCE);
    expected
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn material_probe_genshin_renders_and_saves_png() {
    let expected = run_material_probe(AnimePreset::GenshinClassic, "material_probe_genshin.png");
    println!("[material_probe] genshin expected RGB = {expected:?}");
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn material_probe_zzz_renders_and_saves_png() {
    let expected = run_material_probe(AnimePreset::ZzzHybridPbr, "material_probe_zzz.png");
    println!("[material_probe] zzz expected RGB = {expected:?}");
}
