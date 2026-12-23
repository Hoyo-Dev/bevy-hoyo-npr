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
    AnimeMaterialKind, AnimePreset, GenshinPixelInput, PackedMapBRole, ZzzPixelInput,
    eval_genshin_pixel, eval_zzz_pixel, genshin_ramp_u, genshin_zone, half_lambert,
    matcap_layer_index, zzz_ramp_u, zzz_shading_id,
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

/// Bilinear sample of a linear RGBA8 Ramp at row center `row` and U `u`.
fn sample_ramp_row(ramp: &common::golden_gen::png::PngImage, u: f32, zone: f32) -> [f32; 3] {
    let row = zone as u32;
    let max_x = ramp.width - 1;
    let x_f = (u * ramp.width as f32 - 0.5).clamp(0.0, max_x as f32);
    let x0 = x_f.floor() as u32;
    let x1 = (x0 + 1).min(max_x);
    let t = x_f - x0 as f32;
    let c0 = ramp.rgba8_pixel(x0, row);
    let c1 = ramp.rgba8_pixel(x1, row);
    let mut out = [0.0f32; 3];
    for (channel, value) in out.iter_mut().enumerate() {
        let a = f32::from(c0[channel]) / 255.0;
        let b = f32::from(c1[channel]) / 255.0;
        *value = a + (b - a) * t;
    }
    out
}

/// Expected Genshin probe color via the MAT-04 CPU reference.
///
/// The probe quad samples texel (16,16) everywhere, has world normal +Z, no
/// vertex color (fallback 1.0), camera view +Z and no DirectionalLight, so the
/// shader falls back to the +Z light direction. Material is Face/FaceSdf with
/// default day weight (day Ramp rows) and neutral FaceSdf alpha.
fn genshin_expected_probe_rgb() -> [u8; 3] {
    let root = golden_root().join("textures");
    let base_bytes = fs::read(root.join("base_color.png")).expect("read base_color");
    let base_png = decode_png(&base_bytes).expect("decode base_color");
    let base_texel = base_png.rgba8_pixel(16, 16);
    let base_color = [
        srgb_to_linear(base_texel[0]),
        srgb_to_linear(base_texel[1]),
        srgb_to_linear(base_texel[2]),
    ];

    let ilm_bytes = fs::read(root.join("genshin_ilm.png")).expect("read genshin_ilm");
    let ilm_png = decode_png(&ilm_bytes).expect("decode genshin_ilm");
    let ilm_texel = ilm_png.rgba8_pixel(16, 16);
    let ilm = [
        f32::from(ilm_texel[0]) / 255.0,
        f32::from(ilm_texel[1]) / 255.0,
        f32::from(ilm_texel[2]) / 255.0,
        f32::from(ilm_texel[3]) / 255.0,
    ];

    let ramp_bytes = fs::read(root.join("genshin_ramp_10row.png")).expect("read genshin ramp");
    let ramp_png = decode_png(&ramp_bytes).expect("decode genshin ramp");

    let normal = [0.0, 0.0, 1.0];
    let light_dir = [0.0, 0.0, 1.0];
    let view_dir = [0.0, 0.0, 1.0];
    let shadow_weight = half_lambert(1.0) * ilm[1];
    let ramp_u = genshin_ramp_u(
        shadow_weight,
        AnimeMaterialConfig::default().ramp_shadow_range,
    );
    let zone = genshin_zone(ilm[3]);
    let ramp_day = sample_ramp_row(&ramp_png, ramp_u, zone);
    let ramp_night = ramp_day;
    let input = GenshinPixelInput {
        material_kind: AnimeMaterialKind::Face.code(),
        packed_map_b_role: PackedMapBRole::FaceSdf.code(),
        base_color,
        packed_map_a: ilm,
        packed_map_b: [1.0; 4],
        ramp_day,
        ramp_night,
        vertex_color: [1.0; 4],
        normal,
        tangent: [1.0, 0.0, 0.0],
        light_dir,
        view_dir,
        specular_color: [1.0; 3],
        specular_intensity: 1.0,
        day_night_weight: 0.0,
        ramp_shadow_range: AnimeMaterialConfig::default().ramp_shadow_range,
        ..Default::default()
    };
    let output = eval_genshin_pixel(&input);
    let mut expected = [0u8; 3];
    for channel in 0..3 {
        expected[channel] = (linear_to_srgb(output.color[channel]) * 255.0).round() as u8;
    }
    expected
}

/// Bilinear sample of a linear RGBA8 image at `(u, v)` with clamp addressing.
fn sample_linear_bilinear(png: &common::golden_gen::png::PngImage, u: f32, v: f32) -> [f32; 3] {
    let max_x = png.width - 1;
    let max_y = png.height - 1;
    let x_f = (u * png.width as f32 - 0.5).clamp(0.0, max_x as f32);
    let y_f = (v * png.height as f32 - 0.5).clamp(0.0, max_y as f32);
    let x0 = x_f.floor() as u32;
    let y0 = y_f.floor() as u32;
    let x1 = (x0 + 1).min(max_x);
    let y1 = (y0 + 1).min(max_y);
    let tx = x_f - x0 as f32;
    let ty = y_f - y0 as f32;
    let c00 = png.rgba8_pixel(x0, y0);
    let c10 = png.rgba8_pixel(x1, y0);
    let c01 = png.rgba8_pixel(x0, y1);
    let c11 = png.rgba8_pixel(x1, y1);
    let mut out = [0.0f32; 3];
    for (channel, value) in out.iter_mut().enumerate() {
        let a = f32::from(c00[channel]) / 255.0;
        let b = f32::from(c10[channel]) / 255.0;
        let c = f32::from(c01[channel]) / 255.0;
        let d = f32::from(c11[channel]) / 255.0;
        let top = a + (b - a) * tx;
        let bottom = c + (d - c) * tx;
        *value = top + (bottom - top) * ty;
    }
    out
}

/// Expected ZZZ probe color via the MAT-05 CPU reference at texel (16,16).
///
/// The probe quad has world normal +Z, camera view +Z and no DirectionalLight,
/// so the shader falls back to the +Z light direction. Material is Body/Mix0
/// with the Golden Mix1/Mix0/5x5 Ramp and MatCap array bound.
fn zzz_expected_probe_rgb() -> [u8; 3] {
    let root = golden_root().join("textures");
    let load = |name: &str| {
        let path = root.join(name);
        let bytes = fs::read(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        decode_png(&bytes).unwrap_or_else(|err| panic!("decode {}: {err}", path.display()))
    };
    let base_png = load("base_color.png");
    let base_texel = base_png.rgba8_pixel(16, 16);
    let base_color = [
        srgb_to_linear(base_texel[0]),
        srgb_to_linear(base_texel[1]),
        srgb_to_linear(base_texel[2]),
    ];
    let texel_linear = |png: &common::golden_gen::png::PngImage| {
        let p = png.rgba8_pixel(16, 16);
        [
            f32::from(p[0]) / 255.0,
            f32::from(p[1]) / 255.0,
            f32::from(p[2]) / 255.0,
            f32::from(p[3]) / 255.0,
        ]
    };
    let mix1 = texel_linear(&load("zzz_mix1.png"));
    let mix0 = texel_linear(&load("zzz_mix0.png"));
    let ramp_png = load("zzz_ramp_5x5.png");

    let normal = [0.0, 0.0, 1.0];
    let light_dir = [0.0, 0.0, 1.0];
    let view_dir = [0.0, 0.0, 1.0];
    let lit_half = half_lambert(1.0);
    let shading_id = zzz_shading_id(mix1[0]);
    let level = (lit_half * 5.0).floor().clamp(0.0, 4.0);
    let ramp_u = zzz_ramp_u(lit_half);
    let row = shading_id * 5.0 + level;
    let ramp_color = sample_ramp_row(&ramp_png, ramp_u, row);

    let layer = matcap_layer_index(mix0[3], 4);
    let layer_png = load(&format!("matcap/layer_{layer:02}.png"));
    let matcap_sample = sample_linear_bilinear(&layer_png, 0.5, 0.5);

    let input = ZzzPixelInput {
        material_kind: AnimeMaterialKind::Body.code(),
        base_color,
        packed_map_a: mix1,
        packed_map_b: mix0,
        ramp_color,
        normal,
        tangent: [1.0, 0.0, 0.0],
        light_dir,
        view_dir,
        specular_color: [1.0; 3],
        specular_intensity: 1.0,
        matcap_tint: [1.0; 3],
        matcap_layers: 4,
        matcap_sample,
        has_matcap_array: true,
        ..Default::default()
    };
    let output = eval_zzz_pixel(&input);
    println!(
        "[material_probe] zzz layer={} shading_id={} level={} ramp_u={:.4} \
         matcap_mask={} emissive_mask={} linear={:?}",
        output.matcap_layer,
        output.shading_id,
        output.level,
        output.ramp_u,
        output.matcap_mask,
        output.emissive_mask,
        output.color
    );
    let mut expected = [0u8; 3];
    for channel in 0..3 {
        expected[channel] = (linear_to_srgb(output.color[channel]) * 255.0).round() as u8;
    }
    expected
}

/// Expected probe color: Genshin via MAT-04 CPU reference, ZZZ via MAT-05.
fn expected_probe_rgb(preset: AnimePreset) -> [u8; 3] {
    if preset == AnimePreset::GenshinClassic {
        return genshin_expected_probe_rgb();
    }
    zzz_expected_probe_rgb()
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
    // Both preset paths sample real vertex UVs; pin every UV to the
    // deterministic probe texel center so region means stay exact.
    let mut probe_mesh: Mesh = Cuboid::new(2.0, 2.0, 2.0).into();
    let probe_uv = [16.5 / 64.0, 16.5 / 64.0];
    probe_mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, vec![probe_uv; 24]);
    let mesh = offscreen
        .app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(probe_mesh);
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
