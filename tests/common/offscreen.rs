#![allow(dead_code)]

//! Reusable headless offscreen rendering test fixture.
//!
//! The fixture drives a windowless Bevy [`App`] that renders a 3D scene into an
//! [`Image`] through [`RenderTarget::Image`]. It never adds `WinitPlugin`,
//! `WindowPlugin` or audio plugins, and frames are advanced manually with
//! [`App::update`], so the test process renders quickly and exits without an
//! event loop or leftover process.
//!
//! Pixels are read back from the render target via Bevy's GPU readback
//! [`Readback`] component. The captured image can be saved as PNG (under the
//! git-ignored `tests/output/` directory by default) and asserted against
//! expected colors with region-mean / tolerance helpers.
//!
//! Typical use:
//!
//! ```ignore
//! let mut offscreen = OffscreenApp::new(OffscreenConfig::default());
//! offscreen.app.add_systems(Startup, setup_scene);
//! let image = offscreen.capture().expect("readback");
//! image
//!     .save_png(offscreen_output_path("smoke.png"))
//!     .expect("save png");
//! image.assert_region_color(PixelRegion::full(image.width, image.height), [0, 0, 0], 4.0);
//! ```

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use bevy::{
    app::{App, PluginsState, ScheduleRunnerPlugin, TaskPoolPlugin},
    asset::{AssetPlugin, RenderAssetUsages},
    camera::{CameraPlugin, RenderTarget},
    core_pipeline::{
        CorePipelinePlugin,
        tonemapping::{DebandDither, Tonemapping},
    },
    diagnostic::FrameCountPlugin,
    gizmos::GizmoPlugin,
    gltf::GltfPlugin,
    image::{ImagePlugin, ImageSampler, ImageType},
    light::LightPlugin,
    mesh::MeshPlugin,
    pbr::PbrPlugin,
    prelude::*,
    render::{
        RenderPlugin,
        gpu_readback::{Readback, ReadbackComplete},
        render_resource::{Extent3d, PollType, TextureDimension, TextureFormat, TextureUsages},
        renderer::{RenderAdapterInfo, RenderDevice},
    },
    time::TimePlugin,
    transform::TransformPlugin,
};

/// Directory (relative to the workspace root) that holds generated test images.
/// It is git-ignored via `/tests/output/` in `.gitignore`.
pub const OUTPUT_DIR: &str = "tests/output";

/// Returns `<CARGO_MANIFEST_DIR>/tests/output/<file_name>`.
///
/// [`OffscreenApp::capture_and_save`] creates the parent directory
/// automatically, so callers do not need to prepare it.
pub fn offscreen_output_path(file_name: impl AsRef<Path>) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(OUTPUT_DIR)
        .join(file_name.as_ref())
}

/// Result alias used by the offscreen fixture helpers.
pub type OffscreenResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Configuration for an [`OffscreenApp`].
#[derive(Clone, Debug)]
pub struct OffscreenConfig {
    /// Render target width in pixels.
    pub width: u32,
    /// Render target height in pixels.
    pub height: u32,
    /// Color used to clear the render target each frame.
    pub clear_color: Color,
    /// Distance of the default camera from the origin along +Z.
    pub camera_distance: f32,
    /// Frames rendered before requesting a readback (lets pipelines and
    /// transforms settle and compile).
    pub warmup_frames: u32,
    /// Maximum number of frames to wait for a GPU readback before failing.
    pub max_readback_frames: u32,
}

impl Default for OffscreenConfig {
    fn default() -> Self {
        Self {
            width: 256,
            height: 256,
            clear_color: Color::srgb_u8(16, 32, 72),
            camera_distance: 5.0,
            warmup_frames: 8,
            max_readback_frames: 120,
        }
    }
}

/// Snapshot of the GPU backend/adapter actually selected by wgpu.
#[derive(Clone, Debug)]
pub struct AdapterSnapshot {
    /// Backend name, e.g. `dx12` or `vulkan`.
    pub backend: String,
    /// Adapter name, e.g. `NVIDIA GeForce RTX 4090`.
    pub adapter: String,
    /// Device type (`DiscreteGpu`, `IntegratedGpu`, `Cpu`, ...).
    pub device_type: String,
    pub driver: String,
    pub driver_info: String,
}

impl AdapterSnapshot {
    fn from_render_world(app: &App) -> Self {
        let info = app.world().resource::<RenderAdapterInfo>();
        Self {
            backend: info.backend.to_string(),
            adapter: info.name.clone(),
            device_type: format!("{:?}", info.device_type),
            driver: info.driver.clone(),
            driver_info: info.driver_info.clone(),
        }
    }
}

/// A windowless offscreen render harness: a headless Bevy [`App`] with a
/// `RenderTarget::Image` render target and a default 3D camera looking at the
/// origin.
pub struct OffscreenApp {
    /// The underlying Bevy app. Add your own `Startup`/`Update` systems or
    /// resources to it before calling [`OffscreenApp::capture`].
    pub app: App,
    /// Handle of the `RenderTarget::Image` image that is rendered into.
    pub target: Handle<Image>,
    /// Configuration used to build this harness.
    pub config: OffscreenConfig,
    /// Backend and adapter name selected by wgpu.
    pub adapter: AdapterSnapshot,
}

impl OffscreenApp {
    /// Creates a new windowless offscreen app with a minimal headless plugin
    /// set, finishes plugin initialization and spawns a camera rendering to an
    /// offscreen image of `config.width * config.height` pixels.
    ///
    /// No `WinitPlugin`, `WindowPlugin`, audio plugins or event loop are added;
    /// frames are advanced explicitly via [`OffscreenApp::render_frames`].
    pub fn new(config: OffscreenConfig) -> Self {
        assert!(
            config.width > 0 && config.height > 0,
            "render target cannot be empty"
        );
        let mut app = App::new();
        app.insert_resource(ClearColor(config.clear_color));
        // `camera_system` and window extraction read a few bevy_window messages
        // even when no Window entities exist. Register only those messages so the
        // app stays completely free of WindowPlugin/WinitPlugin.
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
                // Compile pipelines synchronously so frame timing is deterministic.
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
            ScheduleRunnerPlugin::run_once(),
        ));

        // Mirror ScheduleRunnerPlugin's runner startup without entering a loop:
        // wait for asynchronous plugin readiness, then finish and clean up.
        while app.plugins_state() == PluginsState::Adding {
            bevy::tasks::tick_global_task_pools_on_main_thread();
        }
        app.finish();
        app.cleanup();

        let adapter = AdapterSnapshot::from_render_world(&app);
        println!(
            "[offscreen] wgpu backend={} adapter={} device_type={} driver={}",
            adapter.backend, adapter.adapter, adapter.device_type, adapter.driver
        );

        let mut image = Image::new_target_texture(
            config.width,
            config.height,
            TextureFormat::Rgba8UnormSrgb,
            None,
        );
        // GpuReadback copies the render target texture into a buffer, which
        // requires COPY_SRC in addition to RENDER_ATTACHMENT.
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
            Tonemapping::None,
            DebandDither::Disabled,
            Transform::from_xyz(0.0, 0.0, config.camera_distance).looking_at(Vec3::ZERO, Vec3::Y),
        ));

        Self {
            app,
            target,
            config,
            adapter,
        }
    }

    /// Advances the app by `frames` frames and waits for the GPU queue after
    /// each frame so readbacks and submitted work complete deterministically.
    pub fn render_frames(&mut self, frames: u32) {
        for _ in 0..frames {
            self.app.update();
            let poll = self
                .app
                .world()
                .resource::<RenderDevice>()
                .poll(PollType::wait_indefinitely());
            if let Err(err) = poll {
                panic!("failed to poll wgpu device during offscreen render: {err:?}");
            }
        }
    }

    /// Renders a few warmup frames, requests a GPU readback of the render
    /// target via [`Readback`], and returns the captured RGBA8 sRGB pixels.
    pub fn capture(&mut self) -> OffscreenResult<CapturedImage> {
        self.render_frames(self.config.warmup_frames);

        let slot: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
        let slot_for_observer = Arc::clone(&slot);
        let readback_entity = self
            .app
            .world_mut()
            .spawn(Readback::texture(self.target.clone()))
            .observe(move |event: On<ReadbackComplete>| {
                if let Ok(mut guard) = slot_for_observer.lock() {
                    *guard = Some(event.event().data.clone());
                }
            })
            .id();

        let mut raw = None;
        for _ in 0..self.config.max_readback_frames {
            self.render_frames(1);
            raw = slot.lock().ok().and_then(|guard| guard.clone());
            if raw.is_some() {
                break;
            }
        }

        let _ = self.app.world_mut().despawn(readback_entity);

        let raw = raw.ok_or_else(|| {
            format!(
                "offscreen GPU readback did not complete within {} frames",
                self.config.max_readback_frames
            )
        })?;
        CapturedImage::from_readback(self.config.width, self.config.height, &raw)
    }

    /// Captures the render target and saves it as a PNG under `tests/output/`.
    ///
    /// Returns the captured pixels and the written path.
    pub fn capture_and_save(
        &mut self,
        file_name: impl AsRef<Path>,
    ) -> OffscreenResult<(CapturedImage, PathBuf)> {
        let image = self.capture()?;
        let path = image.save_png(offscreen_output_path(file_name))?;
        Ok((image, path))
    }
}

/// A rectangular region of pixels, in top-left-origin image coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRegion {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn full(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }
}

/// CPU-side RGBA8 sRGB image captured from the offscreen render target.
#[derive(Clone, Debug)]
pub struct CapturedImage {
    pub width: u32,
    pub height: u32,
    /// Row-major RGBA8 pixels (`width * height * 4` bytes).
    pub pixels: Vec<u8>,
}

impl CapturedImage {
    /// Converts a raw GPU readback buffer (rows padded to 256-byte alignment)
    /// into tightly packed RGBA8 pixels.
    pub fn from_readback(width: u32, height: u32, raw: &[u8]) -> OffscreenResult<Self> {
        let row_bytes = width as usize * 4;
        let aligned_row_bytes = row_bytes.div_ceil(256) * 256;
        let expected_len = aligned_row_bytes * height as usize;
        if raw.len() < expected_len {
            return Err(format!(
                "GPU readback buffer too small: got {} bytes, expected at least {} bytes \
                 for {}x{} RGBA8 (aligned row stride {})",
                raw.len(),
                expected_len,
                width,
                height,
                aligned_row_bytes
            )
            .into());
        }

        let mut pixels = Vec::with_capacity(row_bytes * height as usize);
        for row in 0..height as usize {
            let start = row * aligned_row_bytes;
            pixels.extend_from_slice(&raw[start..start + row_bytes]);
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Returns the RGBA bytes of a single pixel, if in bounds.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let index = ((y as usize * self.width as usize) + x as usize) * 4;
        let pixel = self.pixels.get(index..index + 4)?;
        Some([pixel[0], pixel[1], pixel[2], pixel[3]])
    }

    /// Computes the mean RGB (0..=255 per channel) over `region`.
    pub fn region_mean_rgb(&self, region: PixelRegion) -> OffscreenResult<[f32; 3]> {
        if region.width == 0 || region.height == 0 {
            return Err("pixel region width and height must be greater than zero".into());
        }
        let x_end = region.x as usize + region.width as usize;
        let y_end = region.y as usize + region.height as usize;
        if x_end > self.width as usize || y_end > self.height as usize {
            return Err(format!(
                "pixel region {:?} is outside {}x{} image bounds",
                region, self.width, self.height
            )
            .into());
        }

        let stride = self.width as usize * 4;
        let mut sums = [0u64; 3];
        for y in region.y as usize..y_end {
            let row_start = y * stride;
            for x in region.x as usize..x_end {
                let index = row_start + x * 4;
                sums[0] += u64::from(self.pixels[index]);
                sums[1] += u64::from(self.pixels[index + 1]);
                sums[2] += u64::from(self.pixels[index + 2]);
            }
        }
        let count = u64::from(region.width) * u64::from(region.height);
        Ok([
            sums[0] as f32 / count as f32,
            sums[1] as f32 / count as f32,
            sums[2] as f32 / count as f32,
        ])
    }

    /// Checks that every channel of the region mean RGB is within `tolerance`
    /// of `expected` (in 0..=255 sRGB byte units).
    pub fn check_region_color(
        &self,
        region: PixelRegion,
        expected: [u8; 3],
        tolerance: f32,
    ) -> OffscreenResult<()> {
        let mean = self.region_mean_rgb(region)?;
        let max_delta = (0..3)
            .map(|channel| (mean[channel] - f32::from(expected[channel])).abs())
            .fold(0.0_f32, f32::max);
        if max_delta > tolerance {
            return Err(format!(
                "pixel color assertion failed for region {:?}: mean RGB = [{:.2}, {:.2}, {:.2}], \
                 expected {:?}, max channel delta {:.2} > tolerance {:.2}",
                region, mean[0], mean[1], mean[2], expected, max_delta, tolerance
            )
            .into());
        }
        Ok(())
    }

    /// Panicking variant of [`CapturedImage::check_region_color`] for terse test
    /// assertions.
    pub fn assert_region_color(&self, region: PixelRegion, expected: [u8; 3], tolerance: f32) {
        if let Err(err) = self.check_region_color(region, expected, tolerance) {
            panic!("{err}");
        }
    }

    /// Saves the image as an sRGB PNG, creating parent directories as needed.
    pub fn save_png(&self, path: impl AsRef<Path>) -> OffscreenResult<PathBuf> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        let image = Image::new(
            Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            self.pixels.clone(),
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::MAIN_WORLD,
        );
        let rgba = image.try_into_dynamic()?.to_rgba8();
        rgba.save(path)?;
        Ok(path.to_path_buf())
    }
}

/// Loads a PNG from disk into a [`CapturedImage`] (RGBA8 sRGB), useful for
/// verifying saved artifacts or comparing against reference images.
pub fn load_png(path: impl AsRef<Path>) -> OffscreenResult<CapturedImage> {
    let bytes = std::fs::read(path)?;
    let image = Image::from_buffer(
        &bytes,
        ImageType::Extension("png"),
        bevy::image::CompressedImageFormats::NONE,
        true,
        ImageSampler::Default,
        RenderAssetUsages::MAIN_WORLD,
    )?;
    let rgba = image.try_into_dynamic()?.to_rgba8();
    Ok(CapturedImage {
        width: rgba.width(),
        height: rgba.height(),
        pixels: rgba.into_raw(),
    })
}
