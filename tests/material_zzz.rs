//! Offscreen GPU tests for the ZzzHybridPbr main shading path (MAT-05).
//!
//! Ignored by the default CPU gate; run with `.\scripts\check.ps1 -Gpu`.
//! Renders custom quads with Golden fixture textures (`base_color`, `zzz_mix1`,
//! `zzz_mix0`, `zzz_ramp_5x5` and a four-layer `matcap_array` assembled from
//! `textures/matcap/layer_00..03.png`), compares captured pixels against the
//! CPU reference in `bevy_hoyo_npr::shading_ref`, verifies the Mix0.B 0.2
//! threshold, MatCap layer selection, GGX highlight strength and
//! Body/Hair/Metal discriminability, and writes PNGs under the git-ignored
//! `tests/output/` directory.

mod common;

use std::sync::{Arc, Mutex};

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
    mesh::MeshPlugin,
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
};
use bevy_hoyo_npr::{
    AnimeAlphaMode, AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeMaterialConfig,
    AnimeMaterialKind, AnimePreset, PackedMapBRole, ZzzPixelInput, ZzzPixelOutput, eval_zzz_pixel,
    half_lambert, matcap_layer_index, zzz_ramp_u, zzz_shading_id,
};
use common::{
    golden_gen::{
        golden_root,
        png::{PngImage, decode_png},
    },
    offscreen::{
        AdapterSnapshot, CapturedImage, OffscreenApp, OffscreenConfig, PixelRegion, load_png,
        offscreen_output_path,
    },
};

const BACKGROUND_RGB: [u8; 3] = [20, 60, 120];
const BACKGROUND_REGION: PixelRegion = PixelRegion::new(8, 8, 40, 40);
const OBJECT_REGION: PixelRegion = PixelRegion::new(118, 118, 20, 20);
const COLOR_TOLERANCE: f32 = 10.0;
const MATCAP_LAYERS: u32 = 4;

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

fn linear_rgb_to_srgb_bytes(rgb: [f32; 3]) -> [u8; 3] {
    [
        (linear_to_srgb(rgb[0]) * 255.0).round() as u8,
        (linear_to_srgb(rgb[1]) * 255.0).round() as u8,
        (linear_to_srgb(rgb[2]) * 255.0).round() as u8,
    ]
}

fn texel_linear(png: &PngImage, x: u32, y: u32) -> [f32; 4] {
    let p = png.rgba8_pixel(x, y);
    [
        f32::from(p[0]) / 255.0,
        f32::from(p[1]) / 255.0,
        f32::from(p[2]) / 255.0,
        f32::from(p[3]) / 255.0,
    ]
}

/// Bilinear sample of a linear RGBA8 image at `(u, v)` with clamp addressing.
fn sample_linear_bilinear(png: &PngImage, u: f32, v: f32) -> [f32; 3] {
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

/// Bilinear sample of a linear RGBA8 Ramp at row center `row` and U `u`.
fn sample_ramp_row(ramp: &PngImage, u: f32, row: f32) -> [f32; 3] {
    let row_index = (row.round() as u32).min(ramp.height - 1);
    sample_linear_bilinear(ramp, u, (row_index as f32 + 0.5) / ramp.height as f32)
}

struct GoldenPixels {
    base_color: PngImage,
    mix1: PngImage,
    mix0: PngImage,
    ramp: PngImage,
    matcap: Vec<PngImage>,
}

fn load_golden_pixels() -> GoldenPixels {
    let root = golden_root().join("textures");
    let load = |relative: &str| {
        let path = root.join(relative);
        let bytes =
            std::fs::read(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        decode_png(&bytes).unwrap_or_else(|err| panic!("decode {}: {err}", path.display()))
    };
    let matcap = (0..MATCAP_LAYERS)
        .map(|layer| load(&format!("matcap/layer_{layer:02}.png")))
        .collect();
    GoldenPixels {
        base_color: load("base_color.png"),
        mix1: load("zzz_mix1.png"),
        mix0: load("zzz_mix0.png"),
        ramp: load("zzz_ramp_5x5.png"),
        matcap,
    }
}

struct GoldenHandles {
    base_color: Handle<Image>,
    normal: Handle<Image>,
    mix1: Handle<Image>,
    mix0: Handle<Image>,
    ramp: Handle<Image>,
}

impl GoldenHandles {
    fn load(asset_server: &AssetServer) -> Self {
        let load =
            |relative: &str| asset_server.load(format!("fixtures/golden/textures/{relative}"));
        Self {
            base_color: load("base_color.png"),
            normal: load("normal.png"),
            mix1: load("zzz_mix1.png"),
            mix0: load("zzz_mix0.png"),
            ramp: load("zzz_ramp_5x5.png"),
        }
    }

    fn all(&self) -> [&Handle<Image>; 5] {
        [
            &self.base_color,
            &self.normal,
            &self.mix1,
            &self.mix0,
            &self.ramp,
        ]
    }
}

/// Assembles the four 64x64 Golden MatCap layers into one `Texture2DArray`.
fn load_matcap_array_image() -> Image {
    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 64;
    let root = golden_root();
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * MATCAP_LAYERS * 4) as usize);
    for layer in 0..MATCAP_LAYERS {
        let path = root.join(format!("textures/matcap/layer_{layer:02}.png"));
        let bytes =
            std::fs::read(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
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
            depth_or_array_layers: MATCAP_LAYERS,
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

/// Builds the headless offscreen harness with [`AnimeCharacterPlugin`].
fn new_zzz_offscreen() -> OffscreenApp {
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
        "[material_zzz] wgpu backend={} adapter={} device_type={} driver={}",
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

/// A camera-facing quad whose vertices all carry the given texel-center UV.
fn probe_quad_mesh(texel: (u32, u32)) -> Mesh {
    let uv = [(texel.0 as f32 + 0.5) / 64.0, (texel.1 as f32 + 0.5) / 64.0];
    let positions = vec![
        [-1.0, -1.0, 0.0],
        [1.0, -1.0, 0.0],
        [1.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0],
        [-1.0, -1.0, 0.0],
    ];
    let normals = vec![[0.0f32, 0.0, 1.0]; 6];
    let uvs = vec![uv; 6];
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

fn build_zzz_scene(
    kind: AnimeMaterialKind,
    texel: (u32, u32),
    specular_intensity: f32,
) -> OffscreenApp {
    let mut offscreen = new_zzz_offscreen();
    let asset_server = offscreen.app.world().resource::<AssetServer>().clone();
    let handles = GoldenHandles::load(&asset_server);
    let matcap_array = offscreen
        .app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(load_matcap_array_image());

    let config = AnimeMaterialConfig {
        material_kind: kind,
        packed_map_b_role: PackedMapBRole::Mix0,
        specular_intensity,
        matcap_layers: MATCAP_LAYERS,
        ..Default::default()
    };
    let material = AnimeCharacterMaterial::new(
        AnimePreset::ZzzHybridPbr,
        config,
        handles.base_color.clone(),
        Some(handles.normal.clone()),
        Some(handles.mix1.clone()),
        Some(handles.mix0.clone()),
        handles.ramp.clone(),
        Some(matcap_array),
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
        .add(probe_quad_mesh(texel));
    offscreen
        .app
        .world_mut()
        .spawn((Mesh3d(mesh), MeshMaterial3d(material_handle)));

    wait_for_images(&mut offscreen, &handles.all());
    offscreen.render_frames(2);
    offscreen
}

/// CPU reference expected sRGB bytes and intermediate outputs for one pixel.
fn expected_zzz_rgb(
    pixels: &GoldenPixels,
    texel: (u32, u32),
    kind: AnimeMaterialKind,
    specular_intensity: f32,
) -> ([u8; 3], ZzzPixelOutput) {
    let (x, y) = texel;
    let base = pixels.base_color.rgba8_pixel(x, y);
    let base_color = [
        srgb_to_linear(base[0]),
        srgb_to_linear(base[1]),
        srgb_to_linear(base[2]),
    ];
    let mix1 = texel_linear(&pixels.mix1, x, y);
    let mix0 = texel_linear(&pixels.mix0, x, y);

    let normal = [0.0, 0.0, 1.0];
    let tangent = [1.0, 0.0, 0.0];
    let light_dir = [0.0, 0.0, 1.0];
    let view_dir = [0.0, 0.0, 1.0];
    let lit_half = half_lambert(normal[2] * light_dir[2]);
    let shading_id = zzz_shading_id(mix1[0]);
    let level = (lit_half * 5.0).floor().clamp(0.0, 4.0);
    let ramp_u = zzz_ramp_u(lit_half);
    let ramp_color = sample_ramp_row(&pixels.ramp, ramp_u, shading_id * 5.0 + level);

    let layer = matcap_layer_index(mix0[3], MATCAP_LAYERS);
    let matcap_sample = sample_linear_bilinear(&pixels.matcap[layer as usize], 0.5, 0.5);

    let input = ZzzPixelInput {
        material_kind: kind.code(),
        base_color,
        packed_map_a: mix1,
        packed_map_b: mix0,
        ramp_color,
        normal,
        tangent,
        light_dir,
        view_dir,
        specular_color: [1.0; 3],
        specular_intensity,
        matcap_tint: [1.0; 3],
        matcap_layers: MATCAP_LAYERS,
        matcap_sample,
        has_matcap_array: true,
        ..Default::default()
    };
    let output = eval_zzz_pixel(&input);
    println!(
        "[material_zzz] texel=({x},{y}) kind={kind:?} intensity={specular_intensity} \
         layer={} masks=({:.4},{:.4}) shading_id={} level={} ramp_u={:.4} \
         rough={:.4} metallic={:.3} hair={:.4} linear={:?}",
        output.matcap_layer,
        output.matcap_mask,
        output.emissive_mask,
        output.shading_id,
        output.level,
        output.ramp_u,
        output.roughness,
        output.metallic,
        output.hair_highlight,
        output.color
    );
    (linear_rgb_to_srgb_bytes(output.color), output)
}

fn capture_case(offscreen: &mut OffscreenApp, file_name: &str) -> CapturedImage {
    offscreen.render_frames(2);
    let (image, png_path) = offscreen
        .capture_and_save(file_name)
        .unwrap_or_else(|err| panic!("offscreen zzz capture failed: {err}"));
    let expected_path = offscreen_output_path(file_name);
    assert_eq!(png_path, expected_path);
    assert!(
        png_path.is_file(),
        "PNG should exist at {}",
        png_path.display()
    );
    assert_eq!((image.width, image.height), (256, 256));
    image.assert_region_color(BACKGROUND_REGION, BACKGROUND_RGB, 12.0);

    let reloaded = load_png(&png_path).expect("saved zzz PNG should reload");
    let object = image
        .region_mean_rgb(OBJECT_REGION)
        .expect("object region in bounds");
    let reloaded_object = reloaded
        .region_mean_rgb(OBJECT_REGION)
        .expect("reloaded object region in bounds");
    for channel in 0..3 {
        assert!(
            (object[channel] - reloaded_object[channel]).abs() <= 1.0,
            "reloaded PNG must match captured pixels"
        );
    }
    image
}

fn region_mean(image: &CapturedImage) -> [f32; 3] {
    image
        .region_mean_rgb(OBJECT_REGION)
        .expect("object region in bounds")
}

fn assert_matches_expected(image: &CapturedImage, expected: [u8; 3], context: &str) {
    let mean = region_mean(image);
    for channel in 0..3 {
        assert!(
            (mean[channel] - f32::from(expected[channel])).abs() <= COLOR_TOLERANCE,
            "{context}: channel {channel} mean {:.2} vs expected {} (tolerance {COLOR_TOLERANCE})",
            mean[channel],
            expected[channel]
        );
    }
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn material_zzz_mix0_threshold_boundary_matches_cpu() {
    let pixels = load_golden_pixels();

    // Probe texels all share x + y = 54 (identical roughness/AO/base gradient
    // and shading zone for the 51/52 pair) while Mix0.B holds 50, 51, 52.
    let cases = [
        ((29u32, 25u32), 50u8, "material_zzz_threshold_50.png"),
        ((19, 35), 51, "material_zzz_threshold_51.png"),
        ((14, 40), 52, "material_zzz_threshold_52.png"),
    ];
    let mut means = Vec::new();
    for ((x, y), expected_b, file_name) in cases {
        let actual_b = pixels.mix0.rgba8_pixel(x, y)[2];
        assert_eq!(
            actual_b, expected_b,
            "Golden zzz_mix0.png texel ({x},{y}).B must be {expected_b}"
        );

        let mut offscreen = build_zzz_scene(AnimeMaterialKind::Body, (x, y), 1.0);
        let image = capture_case(&mut offscreen, file_name);
        let (expected, output) = expected_zzz_rgb(&pixels, (x, y), AnimeMaterialKind::Body, 1.0);
        assert_matches_expected(&image, expected, &format!("zzz mix0.B={expected_b}"));

        match expected_b {
            50 => {
                assert!(output.matcap_mask > 0.99, "B=50/255 enables MatCap mask");
                assert_eq!(output.emissive_mask, 0.0);
            }
            51 => {
                assert_eq!(output.matcap_mask, 0.0, "B=0.2 boundary MatCap mask is 0");
                assert_eq!(
                    output.emissive_mask, 0.0,
                    "B=0.2 boundary Emissive mask is 0"
                );
                assert_eq!(output.matcap_factor, [1.0; 3]);
            }
            52 => {
                assert_eq!(output.matcap_mask, 0.0);
                assert!(
                    output.emissive_mask > 0.0,
                    "B=52/255 enters the Emissive branch"
                );
            }
            _ => unreachable!(),
        }
        means.push(region_mean(&image));
    }

    // 51/255 (zero transition) and 52/255 (tiny emissive) must stay close:
    // the threshold does not introduce a visible discontinuity.
    let boundary = means[1];
    let above = means[2];
    let delta = (0..3)
        .map(|c| (boundary[c] - above[c]).abs())
        .fold(0.0f32, f32::max);
    assert!(
        delta <= 10.0,
        "51/255 → 52/255 should be continuous, max channel delta {delta:.2}"
    );
    assert!(
        (0..3).any(|c| (means[0][c] - boundary[c]).abs() > 4.0),
        "50/255 MatCap branch should differ from the 51/255 boundary pixel"
    );
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn material_zzz_matcap_layers_and_ggx_match_cpu() {
    let pixels = load_golden_pixels();

    // Mix0.A bands [0, 32, 64, 96] (x / 16) select MatCap layers 0..=3 while
    // B=50/255 (rows 16..=31) enables the MatCap mask.
    let layer_cases = [
        (8u32, 0u32, "material_zzz_matcap_layer0.png"),
        (24, 1, "material_zzz_matcap_layer1.png"),
        (40, 2, "material_zzz_matcap_layer2.png"),
        (56, 3, "material_zzz_matcap_layer3.png"),
    ];
    for (x, expected_layer, file_name) in layer_cases {
        let texel = (x, 20u32);
        assert_eq!(pixels.mix0.rgba8_pixel(texel.0, texel.1)[2], 50);
        let mut offscreen = build_zzz_scene(AnimeMaterialKind::Body, texel, 1.0);
        let image = capture_case(&mut offscreen, file_name);
        let (expected, output) = expected_zzz_rgb(&pixels, texel, AnimeMaterialKind::Body, 1.0);
        assert_eq!(
            output.matcap_layer, expected_layer,
            "Mix0.A must select layer {expected_layer}"
        );
        assert!(output.matcap_mask > 0.99, "B=50/255 enables MatCap");
        assert_matches_expected(
            &image,
            expected,
            &format!("zzz matcap layer {expected_layer}"),
        );
    }
    // Explicit A = 96/255 selector check (≈0.3765 -> floor(3.0118) = 3).
    assert_eq!(matcap_layer_index(96.0 / 255.0, MATCAP_LAYERS), 3);

    // GGX highlight strength: texel (56,40) is metallic, high specular mask,
    // roughness 193/255. Compare specular_intensity 1.0 and 0.0 to CPU and
    // verify the highlight visibly contributes.
    let ggx_texel = (56u32, 40u32);
    let mut offscreen = build_zzz_scene(AnimeMaterialKind::Body, ggx_texel, 1.0);
    let lit = capture_case(&mut offscreen, "material_zzz_ggx_intensity1.png");
    let (expected_lit, output_lit) =
        expected_zzz_rgb(&pixels, ggx_texel, AnimeMaterialKind::Body, 1.0);
    assert!(
        output_lit.specular.iter().any(|c| *c > 1e-4),
        "GGX highlight should be non-zero for the selected texel"
    );
    assert_matches_expected(&lit, expected_lit, "zzz ggx intensity 1");

    let mut offscreen = build_zzz_scene(AnimeMaterialKind::Body, ggx_texel, 0.0);
    let unlit = capture_case(&mut offscreen, "material_zzz_ggx_intensity0.png");
    let (expected_unlit, output_unlit) =
        expected_zzz_rgb(&pixels, ggx_texel, AnimeMaterialKind::Body, 0.0);
    assert_eq!(output_unlit.specular, [0.0; 3]);
    assert_matches_expected(&unlit, expected_unlit, "zzz ggx intensity 0");

    let lit_mean = region_mean(&lit);
    let unlit_mean = region_mean(&unlit);
    let delta = (0..3)
        .map(|c| (lit_mean[c] - unlit_mean[c]).abs())
        .fold(0.0f32, f32::max);
    assert!(
        delta > 4.0,
        "GGX highlight should visibly brighten the pixel: delta {delta:.2}"
    );
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn material_zzz_body_hair_metal_are_distinguishable() {
    let pixels = load_golden_pixels();
    let cases = [
        (
            AnimeMaterialKind::Body,
            (8u32, 20u32),
            "material_zzz_body.png",
        ),
        (
            AnimeMaterialKind::Hair,
            (8u32, 20u32),
            "material_zzz_hair.png",
        ),
        (
            AnimeMaterialKind::Metal,
            (8u32, 44u32),
            "material_zzz_metal.png",
        ),
    ];
    let mut means = Vec::new();
    let mut hair_hair_highlight = 0.0;
    for (kind, texel, file_name) in cases {
        let mut offscreen = build_zzz_scene(kind, texel, 1.0);
        let image = capture_case(&mut offscreen, file_name);
        let (expected, output) = expected_zzz_rgb(&pixels, texel, kind, 1.0);
        assert_matches_expected(&image, expected, &format!("zzz {kind:?}"));
        if kind == AnimeMaterialKind::Hair {
            hair_hair_highlight = output.hair_highlight;
            assert!(
                output.hair_highlight > 0.0,
                "Hair kind adds analytic hair highlight"
            );
        }
        if kind == AnimeMaterialKind::Metal {
            assert!(output.metallic > 0.4, "Metal probe texel uses Mix1.G");
        }
        means.push(region_mean(&image));
    }
    assert!(hair_hair_highlight > 0.0);

    for a in 0..means.len() {
        for b in (a + 1)..means.len() {
            let delta = (0..3)
                .map(|c| (means[a][c] - means[b][c]).abs())
                .fold(0.0f32, f32::max);
            assert!(
                delta > 8.0,
                "Body/Hair/Metal outputs must be distinguishable: pair ({a}, {b}) max delta {delta:.2}"
            );
        }
    }
}

#[derive(Clone, Default)]
struct ErrorLogCapture(Arc<Mutex<Vec<String>>>);

struct ErrorMessageVisitor(String);

impl Visit for ErrorMessageVisitor {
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
        let mut visitor = ErrorMessageVisitor(String::new());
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

fn assert_no_validation_errors(captured: &ErrorLogCapture) {
    let errors = captured.0.lock().expect("error log mutex");
    for error in errors.iter() {
        println!("[material_zzz] captured ERROR log: {error}");
    }
    let fatal: Vec<&String> = errors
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
        fatal.is_empty(),
        "wgpu validation/rendering errors were logged: {fatal:?}"
    );
}

fn solid_texture(rgba: [u8; 4], format: TextureFormat) -> Image {
    Image::new(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        rgba.to_vec(),
        format,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    )
}

fn gradient_texture(width: u32, pixels: &[[u8; 4]], format: TextureFormat) -> Image {
    let mut bytes = Vec::with_capacity((width * 4) as usize);
    for pixel in pixels {
        bytes.extend_from_slice(pixel);
    }
    let mut image = Image::new(
        Extent3d {
            width,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        bytes,
        format,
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

struct SolidSceneOptions {
    alpha_mode: AnimeAlphaMode,
    alpha_multiplier: f32,
    base_color: [u8; 4],
    /// `None` = omit normal slot; `Some(None)` = flat [128,128,255];
    /// `Some(Some(px))` = custom solid normal-map texel.
    normal_pixels: Option<Option<[u8; 4]>>,
    specular_mask: u8,
    ramp_gradient: bool,
    add_light: bool,
}

impl Default for SolidSceneOptions {
    fn default() -> Self {
        Self {
            alpha_mode: AnimeAlphaMode::Opaque,
            alpha_multiplier: 1.0,
            base_color: [235, 40, 30, 255],
            normal_pixels: Some(None),
            specular_mask: 0,
            ramp_gradient: false,
            add_light: true,
        }
    }
}

fn build_solid_zzz_scene(options: SolidSceneOptions) -> OffscreenApp {
    let mut offscreen = new_zzz_offscreen();
    let world = offscreen.app.world_mut();
    let base_color = world.resource_mut::<Assets<Image>>().add(solid_texture(
        options.base_color,
        TextureFormat::Rgba8UnormSrgb,
    ));
    let mix1 = world.resource_mut::<Assets<Image>>().add(solid_texture(
        [26, 0, options.specular_mask, 255],
        TextureFormat::Rgba8Unorm,
    ));
    let mix0 = world
        .resource_mut::<Assets<Image>>()
        .add(solid_texture([255, 140, 0, 255], TextureFormat::Rgba8Unorm));
    let ramp = if options.ramp_gradient {
        let pixels: Vec<[u8; 4]> = (0..=255u8)
            .map(|value| [value, value, value, 255])
            .collect();
        world.resource_mut::<Assets<Image>>().add(gradient_texture(
            pixels.len() as u32,
            &pixels,
            TextureFormat::Rgba8Unorm,
        ))
    } else {
        world.resource_mut::<Assets<Image>>().add(solid_texture(
            [255, 255, 255, 255],
            TextureFormat::Rgba8Unorm,
        ))
    };
    let normal = match options.normal_pixels {
        None => None,
        Some(None) => Some(world.resource_mut::<Assets<Image>>().add(solid_texture(
            [128, 128, 255, 255],
            TextureFormat::Rgba8Unorm,
        ))),
        Some(Some(pixels)) => Some(
            world
                .resource_mut::<Assets<Image>>()
                .add(solid_texture(pixels, TextureFormat::Rgba8Unorm)),
        ),
    };
    let config = AnimeMaterialConfig {
        material_kind: AnimeMaterialKind::Body,
        packed_map_b_role: PackedMapBRole::Mix0,
        specular_intensity: 1.0,
        alpha_mode: options.alpha_mode,
        alpha_multiplier: options.alpha_multiplier,
        ..Default::default()
    };
    let material = AnimeCharacterMaterial::new(
        AnimePreset::ZzzHybridPbr,
        config,
        base_color,
        normal,
        Some(mix1),
        Some(mix0),
        ramp,
        None,
    );
    let material = world
        .resource_mut::<Assets<AnimeCharacterMaterial>>()
        .add(material);
    let mesh = world
        .resource_mut::<Assets<Mesh>>()
        .add(probe_quad_mesh((32, 32)));
    world.spawn((Mesh3d(mesh), MeshMaterial3d(material)));
    if options.add_light {
        world.spawn((
            DirectionalLight {
                illuminance: 10_000.0,
                ..default()
            },
            Transform::from_xyz(4.0, 0.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
        ));
    }
    offscreen.render_frames(3);
    offscreen
}

fn capture_center_pixel(offscreen: &mut OffscreenApp, file_name: &str) -> [u8; 4] {
    let (image, _) = offscreen
        .capture_and_save(file_name)
        .unwrap_or_else(|err| panic!("offscreen zzz capture failed: {err}"));
    image.pixel(128, 128).expect("center pixel in bounds")
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn material_zzz_alpha_mask_blend_and_multiplier() {
    let captured = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);
    let background = [
        f32::from(BACKGROUND_RGB[0]),
        f32::from(BACKGROUND_RGB[1]),
        f32::from(BACKGROUND_RGB[2]),
    ];
    let is_background =
        |pixel: [u8; 4]| (0..3).all(|c| (f32::from(pixel[c]) - background[c]).abs() <= 4.0);

    // Mask: opaque texel above cutoff renders; alpha=0 texel is discarded.
    let mut visible = build_solid_zzz_scene(SolidSceneOptions {
        alpha_mode: AnimeAlphaMode::Mask(0.5),
        ..Default::default()
    });
    let visible_pixel = capture_center_pixel(&mut visible, "material_zzz_alpha_mask_visible.png");
    assert!(
        visible_pixel[0] > 180 && visible_pixel[1] < 90,
        "Mask opaque texel must render red, got {visible_pixel:?}"
    );

    let mut discarded = build_solid_zzz_scene(SolidSceneOptions {
        alpha_mode: AnimeAlphaMode::Mask(0.5),
        base_color: [235, 40, 30, 0],
        ..Default::default()
    });
    let discarded_pixel =
        capture_center_pixel(&mut discarded, "material_zzz_alpha_mask_discarded.png");
    assert!(
        is_background(discarded_pixel),
        "Mask alpha=0 texel must be discarded to background, got {discarded_pixel:?}"
    );

    // alpha_multiplier applies to A=255 textures in Mask mode: 0.35 * 255 < 0.5.
    let mut masked_out = build_solid_zzz_scene(SolidSceneOptions {
        alpha_mode: AnimeAlphaMode::Mask(0.5),
        alpha_multiplier: 0.35,
        ..Default::default()
    });
    let masked_out_pixel =
        capture_center_pixel(&mut masked_out, "material_zzz_alpha_mask_multiplier.png");
    assert!(
        is_background(masked_out_pixel),
        "Mask with alpha_multiplier 0.35 on A=255 must fall below cutoff 0.5, got {masked_out_pixel:?}"
    );

    // Blend: A=255 * alpha_multiplier=0.35 shows the red sheet semi-transparent
    // over the blue clear color instead of an opaque red block.
    let mut blended = build_solid_zzz_scene(SolidSceneOptions {
        alpha_mode: AnimeAlphaMode::Blend,
        alpha_multiplier: 0.35,
        ..Default::default()
    });
    let blended_pixel = capture_center_pixel(&mut blended, "material_zzz_alpha_blend_035.png");
    let mut opaque_red = build_solid_zzz_scene(SolidSceneOptions {
        alpha_mode: AnimeAlphaMode::Blend,
        alpha_multiplier: 1.0,
        ..Default::default()
    });
    let opaque_pixel = capture_center_pixel(&mut opaque_red, "material_zzz_alpha_blend_100.png");
    println!(
        "[material_zzz] alpha pixels: visible={visible_pixel:?} discarded={discarded_pixel:?} masked_out={masked_out_pixel:?} blend035={blended_pixel:?} blend100={opaque_pixel:?}"
    );
    assert!(
        opaque_pixel[0] > 180 && opaque_pixel[1] < 90,
        "Blend multiplier 1.0 must render opaque red, got {opaque_pixel:?}"
    );
    // Expected linear blend ~ [147, 54, 99] in sRGB; require mixed color
    // clearly between red and the blue background.
    assert!(
        (120..=175).contains(&blended_pixel[0])
            && (30..=85).contains(&blended_pixel[1])
            && (70..=130).contains(&blended_pixel[2]),
        "Blend alpha 0.35 must let background show through, got {blended_pixel:?}"
    );
    assert!(
        blended_pixel[1] > opaque_pixel[1] + 8 && blended_pixel[2] > opaque_pixel[2] + 40,
        "Blend alpha 0.35 must differ visibly from opaque red, got {blended_pixel:?} vs {opaque_pixel:?}"
    );
    assert_no_validation_errors(&captured);
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn material_zzz_normal_map_perturbs_shading_and_neutral_matches_legacy() {
    let captured = ErrorLogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(captured.clone());
    let _log_guard = tracing::subscriber::set_default(subscriber);

    let mut plain_scene = build_solid_zzz_scene(SolidSceneOptions {
        base_color: [235, 140, 80, 255],
        normal_pixels: None,
        specular_mask: 255,
        ramp_gradient: true,
        add_light: true,
        ..Default::default()
    });
    let plain = capture_center_pixel(&mut plain_scene, "material_zzz_normal_none.png");

    let mut neutral_scene = build_solid_zzz_scene(SolidSceneOptions {
        base_color: [235, 140, 80, 255],
        normal_pixels: Some(None),
        specular_mask: 255,
        ramp_gradient: true,
        add_light: true,
        ..Default::default()
    });
    let neutral = capture_center_pixel(&mut neutral_scene, "material_zzz_normal_neutral.png");

    let mut tilted_scene = build_solid_zzz_scene(SolidSceneOptions {
        base_color: [235, 140, 80, 255],
        normal_pixels: Some(Some([230, 128, 255, 255])),
        specular_mask: 255,
        ramp_gradient: true,
        add_light: true,
        ..Default::default()
    });
    let tilted = capture_center_pixel(&mut tilted_scene, "material_zzz_normal_tilted.png");
    println!("[material_zzz] normal pixels: none={plain:?} neutral={neutral:?} tilted={tilted:?}");
    let neutral_delta = (0..3)
        .map(|c| plain[c].abs_diff(neutral[c]))
        .max()
        .unwrap_or(0);
    assert!(
        neutral_delta <= 1,
        "neutral [128,128,255] normal map must match legacy/no-normal render (delta {neutral_delta}): {plain:?} vs {neutral:?}"
    );
    let tilted_delta = (0..3)
        .map(|c| neutral[c].abs_diff(tilted[c]))
        .max()
        .unwrap_or(0);
    assert!(
        tilted_delta >= 4,
        "tilted normal map must visibly change ZZZ shading, delta {tilted_delta}: {neutral:?} vs {tilted:?}"
    );
    assert_no_validation_errors(&captured);
}
