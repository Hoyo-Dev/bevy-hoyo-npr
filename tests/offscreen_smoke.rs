//! Headless GPU smoke test for the offscreen rendering fixture.
//!
//! Run with `.\scripts\check.ps1 -Gpu` (ignored by the default CPU gate).

mod common;

use bevy::{color::Color, prelude::*};
use common::offscreen::{
    OffscreenApp, OffscreenConfig, PixelRegion, load_png, offscreen_output_path,
};

/// Background is a deep blue clear color.
const BACKGROUND_RGB: [u8; 3] = [20, 60, 120];
/// Bright red unlit cube material.
const OBJECT_RGB: [u8; 3] = [255, 0, 0];
/// Generous tolerance to absorb 8-bit rounding and driver differences.
const COLOR_TOLERANCE: f32 = 12.0;

/// Background corner region: top-left 48x48 block is far outside the centered cube.
const BACKGROUND_REGION: PixelRegion = PixelRegion::new(8, 8, 40, 40);
/// Object center region: the cube's front face covers the image center.
const OBJECT_REGION: PixelRegion = PixelRegion::new(118, 118, 20, 20);

fn spawn_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let cube = meshes.add(Cuboid::new(2.0, 2.0, 2.0));
    let red_unlit = materials.add(StandardMaterial {
        base_color: Color::srgb(1.0, 0.0, 0.0),
        unlit: true,
        ..default()
    });

    commands.spawn((Mesh3d(cube), MeshMaterial3d(red_unlit)));
}

#[test]
#[ignore = "requires GPU: run scripts/check.ps1 -Gpu"]
fn offscreen_smoke_renders_and_saves_png() {
    let mut offscreen = OffscreenApp::new(OffscreenConfig {
        width: 256,
        height: 256,
        clear_color: Color::srgb_u8(BACKGROUND_RGB[0], BACKGROUND_RGB[1], BACKGROUND_RGB[2]),
        ..default()
    });
    offscreen.app.add_systems(Startup, spawn_scene);

    let (image, png_path) = offscreen
        .capture_and_save("offscreen_smoke.png")
        .expect("offscreen render, readback and PNG save should succeed");

    println!(
        "[offscreen_smoke] wgpu backend={} adapter={} device_type={} driver={}",
        offscreen.adapter.backend,
        offscreen.adapter.adapter,
        offscreen.adapter.device_type,
        offscreen.adapter.driver
    );
    assert!(
        !offscreen.adapter.backend.is_empty() && !offscreen.adapter.adapter.is_empty(),
        "wgpu backend and adapter name must be reported"
    );

    let expected_path = offscreen_output_path("offscreen_smoke.png");
    assert_eq!(png_path, expected_path);
    assert!(
        png_path.is_file(),
        "PNG should exist at {}",
        png_path.display()
    );
    assert_eq!((image.width, image.height), (256, 256));

    let background_mean = image
        .region_mean_rgb(BACKGROUND_REGION)
        .expect("background region should be in bounds");
    let object_mean = image
        .region_mean_rgb(OBJECT_REGION)
        .expect("object region should be in bounds");
    println!("[offscreen_smoke] background mean RGB = {background_mean:?}");
    println!("[offscreen_smoke] object mean RGB = {object_mean:?}");

    image.assert_region_color(BACKGROUND_REGION, BACKGROUND_RGB, COLOR_TOLERANCE);
    image.assert_region_color(OBJECT_REGION, OBJECT_RGB, COLOR_TOLERANCE);

    // Reload the written PNG to verify the saved file is valid and matches the readback.
    let reloaded = load_png(&png_path).expect("saved PNG should load back");
    assert_eq!(
        (reloaded.width, reloaded.height),
        (image.width, image.height)
    );
    reloaded.assert_region_color(BACKGROUND_REGION, BACKGROUND_RGB, COLOR_TOLERANCE);
    reloaded.assert_region_color(OBJECT_REGION, OBJECT_RGB, COLOR_TOLERANCE);

    println!("[offscreen_smoke] saved PNG to {}", png_path.display());
}
