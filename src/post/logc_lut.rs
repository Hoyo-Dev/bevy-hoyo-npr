//! LogC LUT color grading post-process (`POST-01`).
//!
//! [`AnimePostProcessPlugin`](crate::AnimePostProcessPlugin) mounts
//! [`LogcLutPass`] in [`AnimeRenderSet::PostLogcLut`] inside
//! `Core3dSystems::PostProcess`, strictly before Bevy's tonemapping system.
//! The pass is only active when the camera carries an [`AnimeCameraPreset`]
//! with `enable_logc_lut == true`, a `Some(logc_lut)` handle, a quality grade
//! that supports LogC LUT (`PcHigh` / `MobileMedium`, never `WebLow`) and
//! `Tonemapping::Linear`. A non-linear camera emits the stable
//! [`ANIME_TONEMAPPING_NONLINEAR`] diagnostic once per camera and skips the
//! pass so the image is never double-mapped. Without a LUT handle the pass is
//! not scheduled and has zero side effects.
//!
//! Bevy 0.20's `FullscreenMaterialPlugin` / [`FullscreenMaterial`] trait
//! provides extraction, dynamic uniform preparation and the fullscreen-triangle
//! schedule ordering, but its pipeline only binds the source texture, one
//! sampler and the material uniform. The LUT needs two additional bindings
//! (texture + sampler), so this module implements [`FullscreenMaterial`] for
//! [`AnimeLogcLutMaterial`] and mirrors `FullscreenMaterialPlugin`'s systems
//! with an extended bind group layout instead of adding the stock plugin
//! (which would produce a bind-group layout mismatch). Ordering still goes
//! through `FullscreenMaterial::schedule_configs`.
//!
//! The Rust functions in this module mirror `src/shaders/logc_lut.wesl`
//! one-to-one for GPU-free unit tests and GPU pixel-reference comparisons.

use std::collections::HashSet;

use bevy::{
    asset::AssetServer,
    core_pipeline::{
        Core3d, Core3dSystems, FullscreenShader,
        fullscreen_material::FullscreenMaterial,
        tonemapping::{Tonemapping, tonemapping},
    },
    ecs::{error::BevyError, schedule::ScheduleConfigs, system::BoxedSystem},
    log::warn,
    prelude::*,
    render::{
        Render, RenderApp, RenderStartup, RenderSystems,
        extract_component::{
            ComponentUniforms, DynamicUniformIndex, ExtractComponent, ExtractComponentPlugin,
            UniformComponentPlugin,
        },
        render_asset::RenderAssets,
        render_resource::{
            AddressMode, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries,
            CachedRenderPipelineId, Canonical, ColorTargetState, ColorWrites, FilterMode,
            FragmentState, MipmapFilterMode, PipelineCache, RenderPassColorAttachment,
            RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor, Sampler,
            SamplerBindingType, SamplerDescriptor, ShaderStages, ShaderType, Specializer,
            SpecializerKey, TextureDimension, TextureFormat, TextureSampleType, TextureView,
            TextureViewId, Variants,
            binding_types::{sampler, texture_2d, texture_3d, uniform_buffer},
        },
        renderer::{RenderContext, RenderDevice, ViewQuery},
        texture::GpuImage,
        view::{
            ExtractedView, PostProcessBindGroupCache, PostProcessBindGroupCacheBuilder, ViewTarget,
        },
    },
    shader::ShaderRef,
};

use crate::{AnimeCameraPreset, AnimeQualityPreset, AnimeRenderSet};

/// Logical embedded path of the LogC LUT fullscreen shader.
pub const ANIME_LOGC_LUT_SHADER_PATH: &str = "embedded://bevy_hoyo_npr/shaders/logc_lut.wesl";

/// Stable diagnostic emitted once per camera when `enable_logc_lut` is set but
/// the camera's [`Tonemapping`] is not [`Tonemapping::Linear`].
pub const ANIME_TONEMAPPING_NONLINEAR: &str = "ANIME_TONEMAPPING_NONLINEAR";

/// Structured log target for LogC LUT diagnostics.
pub const LOGC_LUT_LOG_TARGET: &str = "bevy_hoyo_npr::post::logc_lut";

/// Material uniform flag selecting the 3D LUT shader variant (`LOG_LUT_3D`).
pub const LOGC_LUT_3D_FLAG: u32 = 1 << 0;

/// Linear value above which highlight compression kicks in.
pub const HIGHLIGHT_KNEE: f32 = 1.0;
/// Rational highlight compression strength: `x / (1 + strength * max(x - knee, 0))`.
pub const HIGHLIGHT_COMPRESSION_STRENGTH: f32 = 0.5;

/// Default square LUT edge length (identity/LUT grids are `size^3` texels).
pub const DEFAULT_LOG_LUT_SIZE: u32 = 16;
/// Default packed 2D strip tiles per row (one full row of `size` slices).
pub const DEFAULT_LOG_LUT_TILES_PER_ROW: u32 = 16;

// ---------------------------------------------------------------------------
// CPU reference implementation (mirrors `src/shaders/logc_lut.wesl`)
// ---------------------------------------------------------------------------

/// HDR linear input to ARRI LogC normalized value in `[0, 1]`.
///
/// Mirrors `common::math::linear_to_logc` and
/// `src/material/shading_ref.rs::linear_to_logc`.
pub fn linear_to_logc(x: f32) -> f32 {
    (0.386036 + 0.0734998 * (5.555_556 * x + 0.047996).log2()).clamp(0.0, 1.0)
}

/// Inverse of [`linear_to_logc`] for the valid LogC range `[0, 1]`.
pub fn logc_to_linear(logc: f32) -> f32 {
    let v = logc.clamp(0.0, 1.0);
    let x = (2.0_f32.powf((v - 0.386036) / 0.0734998) - 0.047996) / 5.555_556;
    x.max(0.0)
}

/// Per-channel monotonic highlight compression:
/// `x / (1 + strength * max(x - knee, 0))`.
pub fn highlight_compress_channel(x: f32) -> f32 {
    let over = (x - HIGHLIGHT_KNEE).max(0.0);
    x / (1.0 + HIGHLIGHT_COMPRESSION_STRENGTH * over)
}

/// Apply [`highlight_compress_channel`] to linear RGB.
pub fn highlight_compress_rgb(rgb: [f32; 3]) -> [f32; 3] {
    [
        highlight_compress_channel(rgb[0]),
        highlight_compress_channel(rgb[1]),
        highlight_compress_channel(rgb[2]),
    ]
}

/// Pixel dimensions `[width, height]` of a packed 2D LUT strip.
pub fn lut_strip_size(lut_size: u32, tiles_per_row: u32) -> [u32; 2] {
    let size = lut_size.max(1);
    let tiles = tiles_per_row.max(1);
    let rows = size.div_ceil(tiles);
    [tiles * size, rows * size]
}

/// Pixel origin `[x, y]` of the `astep`-indexed blue slice tile.
pub fn lut_strip_tile_origin(slice: u32, lut_size: u32, tiles_per_row: u32) -> [u32; 2] {
    let size = lut_size.max(1);
    let tiles = tiles_per_row.max(1);
    let col = slice % tiles;
    let row = slice / tiles;
    [col * size, row * size]
}

/// Pixel-center UV inside the packed 2D strip for one blue slice.
///
/// Mirrors `logc_lut_strip_slice_uv` in `src/shaders/logc_lut.wesl`.
pub fn lut_strip_slice_uv(uv: [f32; 2], slice: u32, lut_size: u32, tiles_per_row: u32) -> [f32; 2] {
    let size = lut_size.max(1) as f32;
    let tiles = tiles_per_row.max(1) as f32;
    let rows = (size / tiles).ceil().max(1.0);
    let tex_w = tiles * size;
    let tex_h = rows * size;
    let slice_f = slice as f32;
    let row = (slice_f / tiles).floor();
    let col = slice_f - row * tiles;
    let u = uv[0].clamp(0.0, 1.0);
    let v = uv[1].clamp(0.0, 1.0);
    let px = col * size + u * (size - 1.0) + 0.5;
    let py = row * size + v * (size - 1.0) + 0.5;
    [px / tex_w, py / tex_h]
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn lut_texel(lut: &[[f32; 3]], size: usize, x: usize, y: usize, z: usize) -> [f32; 3] {
    let index = (z * size + y) * size + x;
    lut.get(index).copied().unwrap_or([0.0; 3])
}

fn sample_lut_trilinear(lut: &[[f32; 3]], lut_size: u32, uvw: [f32; 3]) -> [f32; 3] {
    let size_u = lut_size.max(1);
    let size = size_u as usize;
    if lut.len() < size * size * size {
        return [0.0; 3];
    }
    let max_index = (size_u - 1) as f32;
    let coord = [
        uvw[0].clamp(0.0, 1.0) * max_index,
        uvw[1].clamp(0.0, 1.0) * max_index,
        uvw[2].clamp(0.0, 1.0) * max_index,
    ];
    let lower = [
        coord[0].floor().max(0.0) as usize,
        coord[1].floor().max(0.0) as usize,
        coord[2].floor().max(0.0) as usize,
    ];
    let upper = [
        (lower[0] + 1).min(size - 1),
        (lower[1] + 1).min(size - 1),
        (lower[2] + 1).min(size - 1),
    ];
    let frac = [
        coord[0] - lower[0] as f32,
        coord[1] - lower[1] as f32,
        coord[2] - lower[2] as f32,
    ];

    let c000 = lut_texel(lut, size, lower[0], lower[1], lower[2]);
    let c100 = lut_texel(lut, size, upper[0], lower[1], lower[2]);
    let c010 = lut_texel(lut, size, lower[0], upper[1], lower[2]);
    let c110 = lut_texel(lut, size, upper[0], upper[1], lower[2]);
    let c001 = lut_texel(lut, size, lower[0], lower[1], upper[2]);
    let c101 = lut_texel(lut, size, upper[0], lower[1], upper[2]);
    let c011 = lut_texel(lut, size, lower[0], upper[1], upper[2]);
    let c111 = lut_texel(lut, size, upper[0], upper[1], upper[2]);

    let c00 = lerp3(c000, c100, frac[0]);
    let c10 = lerp3(c010, c110, frac[0]);
    let c01 = lerp3(c001, c101, frac[0]);
    let c11 = lerp3(c011, c111, frac[0]);
    let c0 = lerp3(c00, c10, frac[1]);
    let c1 = lerp3(c01, c11, frac[1]);
    lerp3(c0, c1, frac[2])
}

/// Trilinear sample of a logical `size^3` LUT stored slice-major
/// (`index = (z * size + y) * size + x`).
pub fn sample_lut_3d(lut: &[[f32; 3]], lut_size: u32, uvw: [f32; 3]) -> [f32; 3] {
    sample_lut_trilinear(lut, lut_size, uvw)
}

/// Trilinear sample of a packed 2D strip LUT using the same logical layout.
///
/// The strip packing is described by `lut_size` and `tiles_per_row`; the
/// sample result equals [`sample_lut_3d`] for the same code values.
pub fn sample_lut_2d_strip(
    lut: &[[f32; 3]],
    lut_size: u32,
    tiles_per_row: u32,
    uvw: [f32; 3],
) -> [f32; 3] {
    if lut_size == 0 || tiles_per_row == 0 {
        return [0.0; 3];
    }
    sample_lut_trilinear(lut, lut_size, uvw)
}

/// Full CPU reference for one LogC LUT pass pixel:
/// HDR linear → LogC → LUT sample (3D or packed 2D strip) → highlight
/// compression.
pub fn eval_logc_lut_pixel(
    linear_rgb: [f32; 3],
    lut: &[[f32; 3]],
    lut_size: u32,
    tiles_per_row: u32,
    use_3d: bool,
) -> [f32; 3] {
    let logc = [
        linear_to_logc(linear_rgb[0]),
        linear_to_logc(linear_rgb[1]),
        linear_to_logc(linear_rgb[2]),
    ];
    let sampled = if use_3d {
        sample_lut_3d(lut, lut_size, logc)
    } else {
        sample_lut_2d_strip(lut, lut_size, tiles_per_row, logc)
    };
    highlight_compress_rgb(sampled)
}

/// Build an identity grading LUT (`lut[r,g,b] = [u, v, w]`) in LogC code
/// space.
pub fn identity_logc_lut(lut_size: u32) -> Vec<[f32; 3]> {
    let size = lut_size.max(1);
    let denom = (size - 1).max(1) as f32;
    let mut lut = Vec::with_capacity((size * size * size) as usize);
    for z in 0..size {
        for y in 0..size {
            for x in 0..size {
                lut.push([x as f32 / denom, y as f32 / denom, z as f32 / denom]);
            }
        }
    }
    lut
}

// ---------------------------------------------------------------------------
// Enablement rules and diagnostics
// ---------------------------------------------------------------------------

/// Per-camera LogC LUT decision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LogcLutPlan {
    /// Whether `LogcLutPass` should run for this camera.
    pub active: bool,
    /// Whether `ANIME_TONEMAPPING_NONLINEAR` should be emitted (once).
    pub warn_nonlinear: bool,
}

/// Resolve the LogC LUT plan from the quality grade, camera switches and
/// tonemapping mode.
///
/// The pass is active only when `enable_logc_lut` is true, a LUT handle is
/// present, the quality grade supports LogC LUT (`PcHigh`/`MobileMedium`) and
/// the camera uses [`Tonemapping::Linear`]. Any `enable_logc_lut` camera with
/// a non-linear tonemapping emits [`ANIME_TONEMAPPING_NONLINEAR`] and skips
/// the pass.
pub fn logc_lut_plan(
    quality: AnimeQualityPreset,
    enable_logc_lut: bool,
    has_lut: bool,
    tonemapping: Option<Tonemapping>,
) -> LogcLutPlan {
    let linear = matches!(tonemapping, Some(Tonemapping::Linear));
    LogcLutPlan {
        active: enable_logc_lut && has_lut && quality.supports_logc_lut() && linear,
        warn_nonlinear: enable_logc_lut && !linear,
    }
}

// ---------------------------------------------------------------------------
// Material uniform and extracted LUT handle
// ---------------------------------------------------------------------------

/// Fullscreen material uniform for `LogcLutPass`.
///
/// Implements Bevy 0.20's [`FullscreenMaterial`] marker trait. The LUT handle
/// is carried separately by [`LogcLutSource`] because texture handles cannot
/// live in a `ShaderType` uniform struct.
#[derive(Component, ExtractComponent, Clone, Copy, Debug, PartialEq, ShaderType)]
#[extract_app(RenderApp)]
pub struct AnimeLogcLutMaterial {
    /// LUT edge length `N` (`N^3` entries).
    pub lut_size: u32,
    /// Packed 2D strip tiles per row (ignored by the 3D LUT path).
    pub tiles_per_row: u32,
    /// [`LOGC_LUT_3D_FLAG`] selects the `LOG_LUT_3D` shader variant.
    pub flags: u32,
    /// Reserved uniform word (zero for 16-byte alignment).
    pub reserved: u32,
    /// Rational highlight-compression strength.
    pub highlight_strength: f32,
    /// Linear knee above which highlight compression applies.
    pub highlight_knee: f32,
    /// Padding word 0 (uniform 16-byte alignment).
    pub padding0: f32,
    /// Padding word 1 (uniform 16-byte alignment).
    pub padding1: f32,
}

impl Default for AnimeLogcLutMaterial {
    fn default() -> Self {
        Self {
            lut_size: DEFAULT_LOG_LUT_SIZE,
            tiles_per_row: DEFAULT_LOG_LUT_TILES_PER_ROW,
            flags: 0,
            reserved: 0,
            highlight_strength: HIGHLIGHT_COMPRESSION_STRENGTH,
            highlight_knee: HIGHLIGHT_KNEE,
            padding0: 0.0,
            padding1: 0.0,
        }
    }
}

impl FullscreenMaterial for AnimeLogcLutMaterial {
    fn fragment_shader() -> ShaderRef {
        ANIME_LOGC_LUT_SHADER_PATH.into()
    }

    fn schedule_configs(system: ScheduleConfigs<BoxedSystem>) -> ScheduleConfigs<BoxedSystem> {
        // `AnimeRenderSet::PostLogcLut` is already configured as a child of
        // `Core3dSystems::PostProcess` and `.before(tonemapping)` in
        // `build_logc_lut_pass`; adding `Core3dSystems::PostProcess` directly
        // here would create a redundant set-hierarchy edge and trigger Bevy's
        // `hierarchy contains redundant edge(s)` warning.
        system
            .in_set(AnimeRenderSet::PostLogcLut)
            .before(tonemapping)
    }
}

/// Extracted main-world LUT image handle for an active camera.
#[derive(Component, ExtractComponent, Clone, Debug)]
#[extract_app(RenderApp)]
pub struct LogcLutSource {
    handle: Handle<Image>,
}

/// Marker component for the mounted `LogcLutPass` pipeline state on a camera
/// render entity.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct LogcLutPass;

fn logc_lut_layout_from_image(image: &Image) -> (u32, u32, bool) {
    let desc = &image.texture_descriptor;
    if desc.dimension == TextureDimension::D3 {
        return (desc.size.width.max(2), 1, true);
    }
    let total = u64::from(desc.size.width) * u64::from(desc.size.height);
    let cube_root = (total as f64).cbrt().round() as u32;
    let lut_size = if cube_root >= 2 && u64::from(cube_root).pow(3) == total {
        cube_root
    } else {
        desc.size.height.max(2)
    };
    let tiles_per_row = (desc.size.width / lut_size).max(1);
    (lut_size, tiles_per_row, false)
}

#[allow(clippy::type_complexity)]
pub fn apply_logc_lut_camera_setup_system(
    mut commands: Commands,
    global_quality: Option<Res<AnimeQualityPreset>>,
    images: Option<Res<Assets<Image>>>,
    mut warned: Local<HashSet<Entity>>,
    cameras: Query<
        (
            Entity,
            Option<&AnimeCameraPreset>,
            Option<&AnimeQualityPreset>,
            Option<&Tonemapping>,
            Option<&AnimeLogcLutMaterial>,
            Option<&LogcLutSource>,
        ),
        With<Camera3d>,
    >,
) {
    let fallback_quality = global_quality.map(|q| *q).unwrap_or_default();
    for (entity, preset, camera_quality, tonemapping, material, source) in &cameras {
        let Some(preset) = preset else {
            if material.is_some() {
                commands.entity(entity).remove::<AnimeLogcLutMaterial>();
            }
            if source.is_some() {
                commands.entity(entity).remove::<LogcLutSource>();
            }
            continue;
        };
        let quality = camera_quality.copied().unwrap_or(fallback_quality);
        let plan = logc_lut_plan(
            quality,
            preset.enable_logc_lut,
            preset.logc_lut.is_some(),
            tonemapping.copied(),
        );
        if plan.warn_nonlinear && warned.insert(entity) {
            warn!(
                target: LOGC_LUT_LOG_TARGET,
                code = ANIME_TONEMAPPING_NONLINEAR,
                entity = ?entity,
                "ANIME_TONEMAPPING_NONLINEAR: camera Tonemapping is not Linear; skipping LogC LUT"
            );
        }

        if !plan.active {
            if material.is_some() {
                commands.entity(entity).remove::<AnimeLogcLutMaterial>();
            }
            if source.is_some() {
                commands.entity(entity).remove::<LogcLutSource>();
            }
            continue;
        }

        let Some(handle) = preset.logc_lut.clone() else {
            continue;
        };
        let (lut_size, tiles_per_row, use_3d) = images
            .as_deref()
            .and_then(|assets| assets.get(&handle))
            .map(logc_lut_layout_from_image)
            .unwrap_or((DEFAULT_LOG_LUT_SIZE, DEFAULT_LOG_LUT_TILES_PER_ROW, false));
        let desired = AnimeLogcLutMaterial {
            lut_size,
            tiles_per_row,
            flags: if use_3d { LOGC_LUT_3D_FLAG } else { 0 },
            ..Default::default()
        };

        if material.copied() != Some(desired) {
            commands.entity(entity).insert(desired);
        }
        if source.map(|s| &s.handle) != Some(&handle) {
            commands.entity(entity).insert(LogcLutSource { handle });
        }
    }
}

// ---------------------------------------------------------------------------
// Render pipeline and scheduling
// ---------------------------------------------------------------------------

struct LogcLutSpecializer {
    layout_2d: BindGroupLayoutDescriptor,
    layout_3d: BindGroupLayoutDescriptor,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy, SpecializerKey)]
struct LogcLutPipelineKey {
    target_format: TextureFormat,
    log_lut_3d: bool,
}

impl Specializer<RenderPipeline> for LogcLutSpecializer {
    type Key = LogcLutPipelineKey;

    fn specialize(
        &self,
        key: Self::Key,
        descriptor: &mut RenderPipelineDescriptor,
    ) -> Result<Canonical<Self::Key>, BevyError> {
        descriptor.layout = vec![if key.log_lut_3d {
            self.layout_3d.clone()
        } else {
            self.layout_2d.clone()
        }];
        let fragment = descriptor.fragment_mut()?;
        fragment.shader_defs.clear();
        if key.log_lut_3d {
            fragment.shader_defs.push("LOG_LUT_3D".into());
        }
        fragment.set_target(
            0,
            ColorTargetState {
                format: key.target_format,
                blend: None,
                write_mask: ColorWrites::ALL,
            },
        );
        Ok(key)
    }
}

#[derive(Resource)]
struct LogcLutPipeline {
    layout_2d: BindGroupLayoutDescriptor,
    layout_3d: BindGroupLayoutDescriptor,
    sampler: Sampler,
    variants: Variants<RenderPipeline, LogcLutSpecializer>,
}

#[derive(Component)]
struct LogcLutPipelineId(CachedRenderPipelineId);

#[derive(Component)]
struct LogcLutBindGroups {
    cache: PostProcessBindGroupCache,
    lut_view_id: TextureViewId,
    log_lut_3d: bool,
}

fn init_logc_lut_pipeline(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    asset_server: Res<AssetServer>,
    fullscreen_shader: Res<FullscreenShader>,
) {
    let layout_2d = BindGroupLayoutDescriptor::new(
        "anime_logc_lut_bind_group_layout_2d",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<AnimeLogcLutMaterial>(true),
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
            ),
        ),
    );
    let layout_3d = BindGroupLayoutDescriptor::new(
        "anime_logc_lut_bind_group_layout_3d",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<AnimeLogcLutMaterial>(true),
                texture_3d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
            ),
        ),
    );
    let sampler = render_device.create_sampler(&SamplerDescriptor {
        label: Some("anime_logc_lut_sampler"),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        address_mode_w: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Nearest,
        ..Default::default()
    });
    let shader = match AnimeLogcLutMaterial::fragment_shader() {
        ShaderRef::Path(path) => asset_server.load(path),
        ShaderRef::Handle(handle) => handle,
        ShaderRef::Default => {
            warn!("LogcLutMaterial::fragment_shader returned the default shader");
            return;
        }
    };
    let descriptor = RenderPipelineDescriptor {
        label: Some("anime_logc_lut_pipeline".into()),
        layout: vec![layout_2d.clone()],
        vertex: fullscreen_shader.to_vertex_state(),
        fragment: Some(FragmentState {
            shader,
            targets: vec![Some(ColorTargetState {
                format: TextureFormat::Rgba8UnormSrgb,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            ..Default::default()
        }),
        ..Default::default()
    };
    commands.insert_resource(LogcLutPipeline {
        layout_2d: layout_2d.clone(),
        layout_3d: layout_3d.clone(),
        sampler,
        variants: Variants::new(
            LogcLutSpecializer {
                layout_2d,
                layout_3d,
            },
            descriptor,
        ),
    });
}

#[allow(clippy::type_complexity)]
fn prepare_logc_lut_pipelines(
    mut commands: Commands,
    mut pipeline: ResMut<LogcLutPipeline>,
    pipeline_cache: Res<PipelineCache>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    views: Query<
        (
            Entity,
            &ExtractedView,
            Option<&AnimeLogcLutMaterial>,
            Option<&LogcLutSource>,
        ),
        With<ViewTarget>,
    >,
) {
    for (entity, view, material, source) in &views {
        let (Some(_material), Some(source)) = (material, source) else {
            commands.entity(entity).remove::<LogcLutPipelineId>();
            continue;
        };
        let Some(lut_image) = gpu_images.get(&source.handle) else {
            commands.entity(entity).remove::<LogcLutPipelineId>();
            continue;
        };
        let key = LogcLutPipelineKey {
            target_format: view.target_format,
            log_lut_3d: lut_image.texture_descriptor.dimension == TextureDimension::D3,
        };
        match pipeline.variants.specialize(&pipeline_cache, key) {
            Ok(pipeline_id) => {
                commands
                    .entity(entity)
                    .insert(LogcLutPipelineId(pipeline_id));
            }
            Err(err) => {
                warn!("LogC LUT pipeline specialization failed: {err}");
                commands.entity(entity).remove::<LogcLutPipelineId>();
            }
        }
    }
}

#[allow(clippy::type_complexity)]
fn prepare_logc_lut_bind_groups(
    mut commands: Commands,
    pipeline: Option<Res<LogcLutPipeline>>,
    pipeline_cache: Res<PipelineCache>,
    data_uniforms: Res<ComponentUniforms<AnimeLogcLutMaterial>>,
    render_device: Res<RenderDevice>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    mut views: Query<
        (
            Entity,
            &ViewTarget,
            Option<&mut LogcLutBindGroups>,
            Option<&AnimeLogcLutMaterial>,
            Option<&LogcLutSource>,
        ),
        With<ExtractedView>,
    >,
) {
    let Some(pipeline) = pipeline else {
        return;
    };
    let Some(settings_binding) = data_uniforms.uniforms().binding() else {
        return;
    };

    for (entity, view_target, mut maybe_bind_groups, material, source) in &mut views {
        let Some(material) = material else {
            if maybe_bind_groups.is_some() {
                commands.entity(entity).remove::<LogcLutBindGroups>();
            }
            continue;
        };
        let Some(source) = source else {
            if maybe_bind_groups.is_some() {
                commands.entity(entity).remove::<LogcLutBindGroups>();
            }
            continue;
        };
        let Some(lut_image) = gpu_images.get(&source.handle) else {
            if maybe_bind_groups.is_some() {
                commands.entity(entity).remove::<LogcLutBindGroups>();
            }
            continue;
        };
        let log_lut_3d = lut_image.texture_descriptor.dimension == TextureDimension::D3;
        let effective_3d = log_lut_3d;
        let _ = material;
        let layout_desc = if log_lut_3d {
            &pipeline.layout_3d
        } else {
            &pipeline.layout_2d
        };
        let layout = pipeline_cache.get_bind_group_layout(layout_desc);
        let lut_view_id = lut_image.texture_view.id();
        let make_builder = || {
            PostProcessBindGroupCacheBuilder::new(|texture: &TextureView| {
                (
                    texture.id(),
                    render_device.create_bind_group(
                        "anime_logc_lut_bind_group",
                        &layout,
                        &BindGroupEntries::sequential((
                            texture,
                            &pipeline.sampler,
                            settings_binding.clone(),
                            &lut_image.texture_view,
                            &pipeline.sampler,
                        )),
                    ),
                )
            })
        };
        if let Some(bind_groups) = maybe_bind_groups.as_mut() {
            if bind_groups.lut_view_id != lut_view_id
                || bind_groups.log_lut_3d != effective_3d
                || bind_groups.cache.should_update(view_target)
            {
                bind_groups.cache.update(view_target, make_builder());
                bind_groups.lut_view_id = lut_view_id;
                bind_groups.log_lut_3d = effective_3d;
            }
        } else {
            commands.entity(entity).insert(LogcLutBindGroups {
                cache: make_builder().generate_bind_groups(view_target),
                lut_view_id,
                log_lut_3d: effective_3d,
            });
        }
    }
}

fn logc_lut_pass(
    view: ViewQuery<(
        &ViewTarget,
        &DynamicUniformIndex<AnimeLogcLutMaterial>,
        &LogcLutBindGroups,
        &LogcLutPipelineId,
    )>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (view_target, settings_index, bind_groups, pipeline_id) = view.into_inner();
    let Some(pipeline) = pipeline_cache.get_render_pipeline(pipeline_id.0) else {
        return;
    };
    let post_process = view_target.post_process_write();
    let source = post_process.source;
    let destination = post_process.destination;
    let bind_group = bind_groups.cache.get_current_bind_group(source);

    let pass_descriptor = RenderPassDescriptor {
        label: Some("anime_logc_lut_pass"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: destination,
            depth_slice: None,
            resolve_target: None,
            ops: Default::default(),
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    };
    let mut render_pass = ctx.command_encoder().begin_render_pass(&pass_descriptor);
    render_pass.set_pipeline(pipeline);
    render_pass.set_bind_group(0, bind_group, &[settings_index.index()]);
    render_pass.draw(0..3, 0..1);
}

/// Registers the LogC LUT post-process pass and its extracted material.
///
/// Safe under `MinimalPlugins`: without an `AssetServer`/render app only the
/// main-world camera setup system is installed.
pub(crate) fn build_logc_lut_pass(app: &mut App) {
    app.add_systems(PostUpdate, apply_logc_lut_camera_setup_system);

    if !app.world().contains_resource::<AssetServer>() {
        return;
    }
    crate::register_embedded_shaders(app);

    if app.get_sub_app(RenderApp).is_none() {
        return;
    }
    app.add_plugins((
        ExtractComponentPlugin::<AnimeLogcLutMaterial>::default(),
        ExtractComponentPlugin::<LogcLutSource>::default(),
        UniformComponentPlugin::<AnimeLogcLutMaterial>::default(),
    ));

    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app
        .add_systems(RenderStartup, init_logc_lut_pipeline)
        .add_systems(
            Render,
            (
                prepare_logc_lut_pipelines.in_set(RenderSystems::Prepare),
                prepare_logc_lut_bind_groups.in_set(RenderSystems::PrepareBindGroups),
            ),
        );

    if render_app.get_schedule(Core3d).is_none() {
        return;
    }
    render_app.configure_sets(
        Core3d,
        AnimeRenderSet::PostLogcLut
            .after(AnimeRenderSet::ShadowFeatures)
            .in_set(Core3dSystems::PostProcess)
            .before(tonemapping),
    );
    render_app.add_systems(
        Core3d,
        AnimeLogcLutMaterial::schedule_configs(logc_lut_pass.into_configs()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logc_mapping_matches_reference_boundaries() {
        assert!((linear_to_logc(0.0) - 0.06403765).abs() < 1e-5);
        assert!((linear_to_logc(0.18) - 0.39100704).abs() < 1e-5);
        assert!((linear_to_logc(1.0) - 0.5687816).abs() < 1e-5);
        assert!((linear_to_logc(4.0) - 0.7150978).abs() < 1e-5);
        assert!(linear_to_logc(4.0) > linear_to_logc(1.0));
        assert_eq!(linear_to_logc(1000.0), 1.0);
        assert!((logc_to_linear(linear_to_logc(0.18)) - 0.18).abs() < 1e-4);
    }

    #[test]
    fn highlight_compression_is_monotonic_and_identity_below_knee() {
        assert_eq!(highlight_compress_channel(0.0), 0.0);
        assert_eq!(highlight_compress_channel(0.5), 0.5);
        assert_eq!(highlight_compress_channel(HIGHLIGHT_KNEE), HIGHLIGHT_KNEE);
        let mut previous = highlight_compress_channel(HIGHLIGHT_KNEE);
        for step in 1..=20 {
            let x = HIGHLIGHT_KNEE + step as f32 * 0.5;
            let y = highlight_compress_channel(x);
            assert!(y > previous, "highlight compression must stay monotonic");
            assert!(y < x, "values above the knee must be compressed");
            previous = y;
        }
    }

    #[test]
    fn identity_lut_round_trips_logc_domain() {
        let size = 16;
        let lut = identity_logc_lut(size);
        let tiles_per_row = 16;
        for sample in [[0.01, 0.18, 0.5], [1.0, 0.25, 0.05], [4.0, 2.0, 0.1]] {
            let logc = [
                linear_to_logc(sample[0]),
                linear_to_logc(sample[1]),
                linear_to_logc(sample[2]),
            ];
            let sampled_3d = sample_lut_3d(&lut, size, logc);
            let sampled_2d = sample_lut_2d_strip(&lut, size, tiles_per_row, logc);
            for channel in 0..3 {
                assert!((sampled_3d[channel] - logc[channel]).abs() < 1e-3);
                assert!((sampled_2d[channel] - logc[channel]).abs() < 1e-3);
                let back = logc_to_linear(sampled_2d[channel]);
                assert!((back - sample[channel]).abs() < 0.02);
            }
            let graded = eval_logc_lut_pixel(sample, &lut, size, tiles_per_row, false);
            for channel in 0..3 {
                assert!((logc_to_linear(graded[channel]) - sample[channel]).abs() < 0.02);
            }
        }
    }

    #[test]
    fn packed_2d_strip_coordinates_match_layout() {
        let size = 8;
        let tiles_per_row = 8;
        assert_eq!(lut_strip_size(size, tiles_per_row), [64, 8]);
        assert_eq!(lut_strip_tile_origin(0, size, tiles_per_row), [0, 0]);
        assert_eq!(lut_strip_tile_origin(3, size, tiles_per_row), [24, 0]);
        let uv = lut_strip_slice_uv([0.0, 0.0], 3, size, tiles_per_row);
        assert!((uv[0] - (3.0 * 8.0 + 0.5) / 64.0).abs() < 1e-6);
        assert!((uv[1] - 0.5 / 8.0).abs() < 1e-6);
        let max_uv = lut_strip_slice_uv([1.0, 1.0], 3, size, tiles_per_row);
        assert!((max_uv[0] - (3.0 * 8.0 + 7.5) / 64.0).abs() < 1e-6);
        assert!((max_uv[1] - 7.5 / 8.0).abs() < 1e-6);

        // Multiple rows wrap after `tiles_per_row`.
        assert_eq!(lut_strip_size(8, 4), [32, 16]);
        assert_eq!(lut_strip_tile_origin(5, 8, 4), [8, 8]);
        let wrapped = lut_strip_slice_uv([0.0, 0.0], 5, 8, 4);
        assert!((wrapped[0] - 8.5 / 32.0).abs() < 1e-6);
        assert!((wrapped[1] - 8.5 / 16.0).abs() < 1e-6);
    }

    #[test]
    fn plan_gates_quality_lut_and_linear_tonemapping() {
        let linear = Some(Tonemapping::Linear);
        let aces = Some(Tonemapping::AcesFitted);
        assert_eq!(
            logc_lut_plan(AnimeQualityPreset::PcHigh, true, true, linear),
            LogcLutPlan {
                active: true,
                warn_nonlinear: false
            }
        );
        assert!(logc_lut_plan(AnimeQualityPreset::MobileMedium, true, true, linear).active);
        let low = logc_lut_plan(AnimeQualityPreset::WebLow, true, true, linear);
        assert!(!low.active);
        assert!(!low.warn_nonlinear);
        assert!(!logc_lut_plan(AnimeQualityPreset::PcHigh, true, false, linear).active);
        assert!(!logc_lut_plan(AnimeQualityPreset::PcHigh, false, true, linear).active);
        let nonlinear = logc_lut_plan(AnimeQualityPreset::PcHigh, true, true, aces);
        assert!(!nonlinear.active);
        assert!(nonlinear.warn_nonlinear);
        assert!(!logc_lut_plan(AnimeQualityPreset::PcHigh, true, true, None).active);
    }

    #[test]
    fn material_defaults_and_shader_path_are_frozen() {
        assert_eq!(
            ANIME_LOGC_LUT_SHADER_PATH,
            "embedded://bevy_hoyo_npr/shaders/logc_lut.wesl"
        );
        let material = AnimeLogcLutMaterial::default();
        assert_eq!(material.lut_size, 16);
        assert_eq!(material.tiles_per_row, 16);
        assert_eq!(material.flags, 0);
        assert_eq!(material.highlight_strength, HIGHLIGHT_COMPRESSION_STRENGTH);
        assert_eq!(material.highlight_knee, HIGHLIGHT_KNEE);
        let _ = std::any::type_name::<LogcLutPass>();
    }
}
