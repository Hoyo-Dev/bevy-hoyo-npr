//! Offscreen GPU tests for the GenshinClassic main shading path (MAT-04).
//!
//! Ignored by the default CPU gate; run with `.\scripts\check.ps1 -Gpu`.
//! Renders custom quads with Golden fixture textures, compares captured pixels
//! against the CPU reference in `bevy_hoyo_npr::shading_ref`, verifies day/night
//! Ramp blending and Body/Metal/Hair discriminability, and writes PNGs under
//! the git-ignored `tests/output/` directory.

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
    gizmos::GizmoPlugin,
    gltf::GltfPlugin,
    image::ImagePlugin,
    light::LightPlugin,
    mesh::MeshPlugin,
    pbr::PbrPlugin,
    prelude::*,
    render::{
        RenderPlugin,
        render_resource::{
            Extent3d, PrimitiveTopology, TextureDimension, TextureFormat, TextureUsages,
        },
        renderer::RenderAdapterInfo,
    },
    time::TimePlugin,
    transform::TransformPlugin,
};
use bevy_hoyo_npr::{
    AnimeCharacterMaterial, AnimeCharacterPlugin, AnimeDayNight, AnimeMaterialConfig,
    AnimeMaterialKind, AnimePreset, GenshinPixelInput, PackedMapBRole, eval_genshin_pixel,
    genshin_ramp_u, genshin_zone, half_lambert,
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

const PROBE_TEXEL_X: u32 = 16;
const PROBE_TEXEL_Y: u32 = 48;
const RAMP_SHADOW_RANGE: f32 = 0.5;
/// Main directional light from the surface towards the light (grazing-ish so
/// the Ramp U lands inside the LUT rather than at the 0.997 clamp).
const LIGHT_DIR: [f32; 3] = [0.95, 0.0, 0.30];

fn probe_uv() -> [f32; 2] {
    [
        (PROBE_TEXEL_X as f32 + 0.5) / 64.0,
        (PROBE_TEXEL_Y as f32 + 0.5) / 64.0,
    ]
}

struct GoldenHandles {
    base_color: Handle<Image>,
    genshin_ilm: Handle<Image>,
    genshin_ramp: Handle<Image>,
    genshin_metal: Handle<Image>,
    genshin_hair: Handle<Image>,
}

impl GoldenHandles {
    fn load(asset_server: &AssetServer) -> Self {
        let load =
            |relative: &str| asset_server.load(format!("fixtures/golden/textures/{relative}"));
        Self {
            base_color: load("base_color.png"),
            genshin_ilm: load("genshin_ilm.png"),
            genshin_ramp: load("genshin_ramp_10row.png"),
            genshin_metal: load("genshin_metal_map.png"),
            genshin_hair: load("genshin_hair_spec.png"),
        }
    }

    fn all(&self) -> [&Handle<Image>; 5] {
        [
            &self.base_color,
            &self.genshin_ilm,
            &self.genshin_ramp,
            &self.genshin_metal,
            &self.genshin_hair,
        ]
    }
}

struct GoldenPixels {
    base_color: PngImage,
    ilm: PngImage,
    ramp: PngImage,
    metal: PngImage,
    hair: PngImage,
}

fn load_golden_pixels() -> GoldenPixels {
    let root = golden_root().join("textures");
    let load = |name: &str| {
        let path = root.join(name);
        let bytes =
            std::fs::read(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        decode_png(&bytes).unwrap_or_else(|err| panic!("decode {}: {err}", path.display()))
    };
    GoldenPixels {
        base_color: load("base_color.png"),
        ilm: load("genshin_ilm.png"),
        ramp: load("genshin_ramp_10row.png"),
        metal: load("genshin_metal_map.png"),
        hair: load("genshin_hair_spec.png"),
    }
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

fn solid_image(pixel: [u8; 4], format: TextureFormat) -> Image {
    Image::new(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixel.to_vec(),
        format,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    )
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

/// Bilinear sample of a linear RGBA8 Ramp at row center `row` and U `u`.
fn sample_ramp_row(ramp: &PngImage, u: f32, zone: f32, is_night: bool) -> [f32; 3] {
    let row = zone as u32 + if is_night { 5 } else { 0 };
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

fn normalized(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / len, v[1] / len, v[2] / len]
}

/// CPU reference expected sRGB bytes for a Genshin pixel at the probe texel.
fn expected_genshin_rgb(
    pixels: &GoldenPixels,
    kind: AnimeMaterialKind,
    role: PackedMapBRole,
    day_night_weight: f32,
) -> [u8; 3] {
    let base_png = pixels.base_color.rgba8_pixel(PROBE_TEXEL_X, PROBE_TEXEL_Y);
    let base_color = [
        srgb_to_linear(base_png[0]),
        srgb_to_linear(base_png[1]),
        srgb_to_linear(base_png[2]),
    ];
    let ilm = texel_linear(&pixels.ilm, PROBE_TEXEL_X, PROBE_TEXEL_Y);
    let packed_map_b = match role {
        PackedMapBRole::MetalMap => texel_linear(&pixels.metal, PROBE_TEXEL_X, PROBE_TEXEL_Y),
        PackedMapBRole::HairSpec => texel_linear(&pixels.hair, PROBE_TEXEL_X, PROBE_TEXEL_Y),
        _ => [1.0, 1.0, 1.0, 1.0],
    };

    let normal = [0.0, 0.0, 1.0];
    let tangent = [1.0, 0.0, 0.0];
    let light_dir = normalized(LIGHT_DIR);
    let view_dir = [0.0, 0.0, 1.0];
    let n_dot_l = normal[2] * light_dir[2];
    let shadow_weight = half_lambert(n_dot_l) * ilm[1];
    let ramp_u = genshin_ramp_u(shadow_weight, RAMP_SHADOW_RANGE);
    let zone = genshin_zone(ilm[3]);

    let ramp_day = sample_ramp_row(&pixels.ramp, ramp_u, zone, false);
    let ramp_night = sample_ramp_row(&pixels.ramp, ramp_u, zone, true);

    let input = GenshinPixelInput {
        material_kind: kind.code(),
        packed_map_b_role: role.code(),
        base_color,
        packed_map_a: ilm,
        packed_map_b,
        ramp_day,
        ramp_night,
        vertex_color: [1.0, 1.0, 1.0, 1.0],
        normal,
        tangent,
        light_dir,
        view_dir,
        specular_color: [1.0, 1.0, 1.0],
        specular_intensity: 1.0,
        day_night_weight,
        ramp_shadow_range: RAMP_SHADOW_RANGE,
        ..Default::default()
    };
    let output = eval_genshin_pixel(&input);
    println!(
        "[material_genshin] kind={kind:?} role={role:?} weight={day_night_weight} \
         zone={} ramp_u={:.4} hard_spec={} hair={:.4} linear={:?}",
        output.zone, output.ramp_u, output.hard_specular, output.hair_highlight, output.color
    );
    linear_rgb_to_srgb_bytes(output.color)
}

/// Builds the headless offscreen harness with [`AnimeCharacterPlugin`].
fn new_genshin_offscreen() -> OffscreenApp {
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
        "[material_genshin] wgpu backend={} adapter={} device_type={} driver={}",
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

/// A camera-facing quad whose vertices all carry the probe texel-center UV.
fn probe_quad_mesh() -> Mesh {
    let uv = probe_uv();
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

fn build_genshin_scene(
    kind: AnimeMaterialKind,
    role: PackedMapBRole,
) -> (OffscreenApp, GoldenHandles, Handle<AnimeCharacterMaterial>) {
    let mut offscreen = new_genshin_offscreen();
    let asset_server = offscreen.app.world().resource::<AssetServer>().clone();
    let handles = GoldenHandles::load(&asset_server);

    let packed_b = match role {
        PackedMapBRole::MetalMap => Some(handles.genshin_metal.clone()),
        PackedMapBRole::HairSpec => Some(handles.genshin_hair.clone()),
        _ => None,
    };
    let config = AnimeMaterialConfig {
        material_kind: kind,
        packed_map_b_role: role,
        ..Default::default()
    };
    let material = AnimeCharacterMaterial::new(
        AnimePreset::GenshinClassic,
        config,
        handles.base_color.clone(),
        None,
        Some(handles.genshin_ilm.clone()),
        packed_b,
        handles.genshin_ramp.clone(),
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
        .add(probe_quad_mesh());
    offscreen
        .app
        .world_mut()
        .spawn((Mesh3d(mesh), MeshMaterial3d(material_handle.clone())));

    let light_dir = normalized(LIGHT_DIR);
    let light_transform =
        Transform::from_xyz(light_dir[0] * 5.0, light_dir[1] * 5.0, light_dir[2] * 5.0)
            .looking_at(Vec3::ZERO, Vec3::Y);
    offscreen.app.world_mut().spawn((
        DirectionalLight {
            illuminance: 10_000.0,
            ..default()
        },
        light_transform,
    ));

    wait_for_images(&mut offscreen, &handles.all());
    offscreen.render_frames(2);
    (offscreen, handles, material_handle)
}

fn set_day_night_and_capture(
    offscreen: &mut OffscreenApp,
    _handles: &GoldenHandles,
    weight: f32,
    file_name: &str,
) -> CapturedImage {
    offscreen
        .app
        .world_mut()
        .resource_mut::<AnimeDayNight>()
        .weight = weight;
    // Let the sync system mirror the weight into the material uniform and the
    // render world re-extract the modified material.
    offscreen.render_frames(4);
    let (image, png_path) = offscreen
        .capture_and_save(file_name)
        .unwrap_or_else(|err| panic!("offscreen genshin capture failed: {err}"));
    let expected_path = offscreen_output_path(file_name);
    assert_eq!(png_path, expected_path);
    assert!(
        png_path.is_file(),
        "PNG should exist at {}",
        png_path.display()
    );
    assert_eq!((image.width, image.height), (256, 256));
    image.assert_region_color(BACKGROUND_REGION, BACKGROUND_RGB, 12.0);

    let reloaded = load_png(&png_path).expect("saved genshin PNG should reload");
    let object = image
        .region_mean_rgb(OBJECT_REGION)
        .expect("object region in bounds");
    println!(
        "[material_genshin] {file_name}: object mean RGB = [{:.2}, {:.2}, {:.2}]",
        object[0], object[1], object[2]
    );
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

fn assert_matches_expected(image: &CapturedImage, expected: [u8; 3], context: &str) {
    let mean = image
        .region_mean_rgb(OBJECT_REGION)
        .expect("object region in bounds");
    for channel in 0..3 {
        assert!(
            (mean[channel] - f32::from(expected[channel])).abs() <= COLOR_TOLERANCE,
            "{context}: channel {channel} mean {:.2} vs expected {} (tolerance {COLOR_TOLERANCE})",
            mean[channel],
            expected[channel]
        );
    }
}

fn region_mean(image: &CapturedImage) -> [f32; 3] {
    image
        .region_mean_rgb(OBJECT_REGION)
        .expect("object region in bounds")
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn material_genshin_day_night_ramp_blend_matches_cpu_reference() {
    let pixels = load_golden_pixels();
    let (mut offscreen, handles, _material) =
        build_genshin_scene(AnimeMaterialKind::Body, PackedMapBRole::Unused);

    let day = set_day_night_and_capture(&mut offscreen, &handles, 0.0, "material_genshin_day.png");
    let night =
        set_day_night_and_capture(&mut offscreen, &handles, 1.0, "material_genshin_night.png");

    let expected_day = expected_genshin_rgb(
        &pixels,
        AnimeMaterialKind::Body,
        PackedMapBRole::Unused,
        0.0,
    );
    let expected_night = expected_genshin_rgb(
        &pixels,
        AnimeMaterialKind::Body,
        PackedMapBRole::Unused,
        1.0,
    );
    assert_matches_expected(&day, expected_day, "genshin day");
    assert_matches_expected(&night, expected_night, "genshin night");

    let day_mean = region_mean(&day);
    let night_mean = region_mean(&night);
    let warmth_day = day_mean[0] - day_mean[2];
    let warmth_night = night_mean[0] - night_mean[2];
    assert!(
        warmth_day > warmth_night + 20.0,
        "day Ramp should be significantly warmer than night: day warmth {warmth_day:.2}, \
         night warmth {warmth_night:.2}"
    );
    let max_delta = (0..3)
        .map(|c| (day_mean[c] - night_mean[c]).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_delta > 20.0,
        "day/night brightness/color difference too small: max delta {max_delta:.2}"
    );
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn material_genshin_body_metal_hair_outputs_are_distinct_and_match_cpu() {
    let pixels = load_golden_pixels();
    let cases = [
        (
            AnimeMaterialKind::Body,
            PackedMapBRole::Unused,
            "material_genshin_body.png",
        ),
        (
            AnimeMaterialKind::Metal,
            PackedMapBRole::MetalMap,
            "material_genshin_metal.png",
        ),
        (
            AnimeMaterialKind::Hair,
            PackedMapBRole::HairSpec,
            "material_genshin_hair.png",
        ),
    ];
    let mut means = Vec::new();
    for (kind, role, file_name) in cases {
        let (mut offscreen, handles, _material) = build_genshin_scene(kind, role);
        let image = set_day_night_and_capture(&mut offscreen, &handles, 0.0, file_name);
        let expected = expected_genshin_rgb(&pixels, kind, role, 0.0);
        assert_matches_expected(&image, expected, &format!("genshin {kind:?}"));
        means.push(region_mean(&image));
    }

    for a in 0..means.len() {
        for b in (a + 1)..means.len() {
            let delta = (0..3)
                .map(|c| (means[a][c] - means[b][c]).abs())
                .fold(0.0f32, f32::max);
            assert!(
                delta > 8.0,
                "Body/Metal/Hair outputs must be distinguishable: pair ({}, {}) max delta {delta:.2}",
                a,
                b
            );
        }
    }

    // HairSpec adds analytic hair highlight on top of the Body shading while
    // MetalMap dims/brightens diffuse via its G mask, so each differs in the
    // expected direction from Body.
    let body = means[0];
    let metal = means[1];
    let hair = means[2];
    assert!(
        metal[0] > body[0] || metal[1] > body[1],
        "MetalMap G > 0.5 should brighten metal diffuse versus body: metal {metal:?}, body {body:?}"
    );
    assert!(
        hair[0] > body[0] && hair[1] > body[1] && hair[2] > body[2],
        "HairSpec primary highlight should add specular energy across RGB: hair {hair:?}, body {body:?}"
    );
}

fn render_face_tint_scene(
    day_tint: Option<[f32; 3]>,
    night_tint: Option<[f32; 3]>,
    weight: f32,
    file_name: &str,
) -> CapturedImage {
    let mut offscreen = new_genshin_offscreen();
    offscreen
        .app
        .world_mut()
        .insert_resource(AnimeDayNight { weight });
    let world = offscreen.app.world_mut();
    let (base_color, ramp_lut, packed_map_a, packed_map_b) = {
        let mut images = world.resource_mut::<Assets<Image>>();
        (
            images.add(solid_image(
                [214, 176, 166, 255],
                TextureFormat::Rgba8UnormSrgb,
            )),
            images.add(solid_image([255, 255, 255, 255], TextureFormat::Rgba8Unorm)),
            // ILM: R=1, G=1, B=0 (no hard spec), A=0 (zone 0).
            images.add(solid_image([255, 255, 0, 0], TextureFormat::Rgba8Unorm)),
            // FaceSDF threshold T = 0 so a back light gives full FaceSDF shadow.
            images.add(solid_image([0, 0, 0, 255], TextureFormat::Rgba8Unorm)),
        )
    };
    let config = AnimeMaterialConfig {
        material_kind: AnimeMaterialKind::Face,
        packed_map_b_role: PackedMapBRole::FaceSdf,
        face_shadow_day_tint: day_tint,
        face_shadow_night_tint: night_tint,
        ..Default::default()
    };
    let material = AnimeCharacterMaterial::new(
        AnimePreset::GenshinClassic,
        config,
        base_color,
        None,
        Some(packed_map_a),
        Some(packed_map_b),
        ramp_lut,
        None,
    );
    let material_handle = world
        .resource_mut::<Assets<AnimeCharacterMaterial>>()
        .add(material);
    let mesh = world.resource_mut::<Assets<Mesh>>().add(probe_quad_mesh());
    world.spawn((Mesh3d(mesh), MeshMaterial3d(material_handle)));
    // Light from behind the face (-Z) => FaceSDF s = 1 (full shadow).
    world.spawn((
        DirectionalLight {
            illuminance: 10_000.0,
            shadow_maps_enabled: false,
            ..default()
        },
        Transform::from_xyz(0.0, 0.0, -5.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    offscreen.render_frames(4);
    let (image, png_path) = offscreen
        .capture_and_save(file_name)
        .unwrap_or_else(|err| panic!("offscreen face tint capture failed: {err}"));
    assert!(png_path.is_file());
    image
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn material_genshin_face_shadow_tint_day_night_and_default_none() {
    let warm = [0.9765, 0.8027, 0.8027];
    let cold = [0.9118, 0.7844, 0.7844];

    // Default None stays on the old ramp_lut path and is unaffected by weight.
    let none_day = render_face_tint_scene(None, None, 0.0, "material_face_tint_none_day.png");
    let none_night = render_face_tint_scene(None, None, 1.0, "material_face_tint_none_night.png");
    let none_delta = max_channel_delta_region(&none_day, &none_night, OBJECT_REGION);
    assert!(
        none_delta <= 1.0,
        "default None face tint must stay pixel-identical across day/night weight, got delta {none_delta:.2}"
    );

    let day = render_face_tint_scene(Some(warm), Some(cold), 0.0, "material_face_tint_day.png");
    let night = render_face_tint_scene(Some(warm), Some(cold), 1.0, "material_face_tint_night.png");
    let mean_none = none_day
        .region_mean_rgb(OBJECT_REGION)
        .expect("none region in bounds");
    let mean_day = day
        .region_mean_rgb(OBJECT_REGION)
        .expect("day region in bounds");
    let mean_night = night
        .region_mean_rgb(OBJECT_REGION)
        .expect("night region in bounds");
    println!(
        "[material_genshin] face tint means none={mean_none:?} day={mean_day:?} night={mean_night:?}"
    );

    // Shadow tint visibly darkens the shadowed face versus the white ramp.
    for channel in 0..3 {
        assert!(
            mean_none[channel] - mean_day[channel] > 1.0,
            "warm pink tint must soften/darken face shadow channel {channel}: \
             none={mean_none:?} day={mean_day:?}"
        );
    }
    // Day warm tint vs night cold tint: warm is brighter in R and relatively
    // warmer (lower G/R, B/R ratio) than the cold night tint.
    assert!(
        mean_day[0] > mean_night[0] + 1.0,
        "day warm tint must be redder than night cold tint: day={mean_day:?} night={mean_night:?}"
    );
    let warm_ratio_day = mean_day[1] / mean_day[0].max(1e-3);
    let warm_ratio_night = mean_night[1] / mean_night[0].max(1e-3);
    assert!(
        warm_ratio_day < warm_ratio_night,
        "day tint should be warmer (lower G/R) than night tint: day={warm_ratio_day:.4} night={warm_ratio_night:.4}"
    );
    assert!(
        mean_day[1] > mean_day[2] * 0.5 && mean_day[0] > mean_day[1],
        "warm shadow should still read as a soft pink rather than gray: day={mean_day:?}"
    );
}

fn max_channel_delta_region(a: &CapturedImage, b: &CapturedImage, region: PixelRegion) -> f32 {
    let mut max_delta = 0.0f32;
    for y in region.y..region.y + region.height {
        for x in region.x..region.x + region.width {
            let pa = a.pixel(x, y).expect("pixel a in bounds");
            let pb = b.pixel(x, y).expect("pixel b in bounds");
            for channel in 0..3 {
                max_delta = max_delta.max((f32::from(pa[channel]) - f32::from(pb[channel])).abs());
            }
        }
    }
    max_delta
}
