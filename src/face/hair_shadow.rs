//! Screen-space bang shadow mask pass and optional proxy mesh shadow pass
//! (`FACE-02`).
//!
//! [`HairShadowPlugin`] mounts two independent custom `Core3d` passes:
//!
//! 1. **`HairMaskPass`** in [`AnimeRenderSet::PrepassHairMask`] (after
//!    `Core3dSystems::Prepass`, before `Core3dSystems::MainPass`). Only meshes
//!    explicitly marked [`AnimeHairPart`] are drawn into a full-resolution
//!    `R8Unorm` single-channel linear target (clamp, no mipmaps, rebuilt on
//!    resolution change). The pass binds the shared prepass depth buffer with
//!    a read-only `GreaterEqual` test so hair hidden **behind** the face or
//!    other opaque geometry never writes mask coverage (only hair in front of
//!    the scene casts a screen-space shadow). The target is exposed to the main
//!    material shader through Bevy's view transmission slot (view bind group
//!    bindings 24/25) so the frozen `AnimeCharacterMaterial` 1..=12
//!    texture/sampler binding layout is untouched. When the camera plan
//!    disables the screen-space mask (quality grade or
//!    `AnimeCameraPreset::enable_hair_shadow == false`) no texture is created
//!    and the pass is skipped.
//! 2. **`AnimeHairShadowProxy` proxy pass** in
//!    [`AnimeRenderSet::ShadowFeatures`]. Independently draws visible meshes
//!    marked [`AnimeHairShadowProxy`] with multiply blending onto the main
//!    color target, using the shared main depth buffer. It is intended for
//!    quality grades without the screen-space mask (e.g. `MobileMedium`).
//!
//! The main material shader consumes the mask inside
//! `@if(HAIR_SHADOW_ENABLED)` (see `src/shaders/anime_material.wesl`).
//! The CPU reference helpers in this module mirror the WESL constants and
//! formulas one-to-one for GPU-free unit tests.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use bevy::{
    asset::UntypedAssetId,
    camera::visibility::ViewVisibility,
    core_pipeline::{Core3d, Core3dSystems},
    log::error,
    mesh::Mesh3d,
    pbr::{
        DrawMesh, MeshPipeline, MeshPipelineKey, MeshPipelineSystems, RenderMeshInstances,
        ScreenSpaceTransmission, SetMeshBindGroup, SetMeshViewBindGroup,
        SetMeshViewBindingArrayBindGroup, ViewKeyCache, ViewTransmissionTexture,
    },
    prelude::*,
    render::{
        Extract, ExtractSchedule, GpuResourceAppExt, Render, RenderApp, RenderDebugFlags,
        RenderStartup, RenderSystems,
        batching::{
            NoAutomaticBatching,
            gpu_preprocessing::{GpuPreprocessingMode, GpuPreprocessingSupport},
        },
        camera::ExtractedCamera,
        mesh::{
            MeshVertexBufferLayoutRef, RenderMesh,
            allocator::{MeshAllocator, MeshSlabs},
        },
        render_asset::RenderAssets,
        render_phase::{
            AddRenderCommand, BinnedPhaseItem, BinnedRenderPhasePlugin, BinnedRenderPhaseType,
            CachedRenderPipelinePhaseItem, DrawFunctionId, DrawFunctions, InputUniformIndex,
            PhaseItem, PhaseItemBatchSetKey, PhaseItemExtraIndex, SetItemPipeline,
            ViewBinnedRenderPhases,
        },
        render_resource::{
            AddressMode, BlendComponent, BlendFactor, BlendOperation, BlendState,
            CachedRenderPipelineId, ColorWrites, CompareFunction, Extent3d, FilterMode, LoadOp,
            MipmapFilterMode, Operations, PipelineCache, RenderPassColorAttachment,
            RenderPassDescriptor, RenderPipelineDescriptor, Sampler, SamplerDescriptor,
            SpecializedMeshPipeline, SpecializedMeshPipelineError, SpecializedMeshPipelines,
            StoreOp, Texture, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
            TextureView,
        },
        renderer::{RenderContext, RenderDevice, ViewQuery},
        sync_world::{MainEntity, MainEntityHashSet},
        view::{
            ExtractedView, NoIndirectDrawing, RenderVisibleEntities, RetainedViewEntity,
            ViewDepthStencilTexture, ViewTarget,
        },
    },
    shader::Shader,
};

use crate::{
    AnimeCameraPreset, AnimeHairPart, AnimeHairShadowProxy, AnimeQualityPreset, AnimeRenderSet,
};

/// Logical embedded path of the hair mask shader.
pub const ANIME_HAIR_MASK_SHADER_PATH: &str = "embedded://bevy_hoyo_npr/shaders/hair_mask.wesl";
/// Logical embedded path of the proxy hair shadow shader.
pub const ANIME_HAIR_SHADOW_PROXY_SHADER_PATH: &str =
    "embedded://bevy_hoyo_npr/shaders/hair_shadow_proxy.wesl";

/// Format of the full-resolution hair mask target.
pub const HAIR_MASK_FORMAT: TextureFormat = TextureFormat::R8Unorm;

/// View-space depth at which the shadow offset equals the base pixel count.
pub const HAIR_SHADOW_REFERENCE_DEPTH: f32 = 5.0;
/// Base screen-space offset in pixels at [`HAIR_SHADOW_REFERENCE_DEPTH`].
pub const HAIR_SHADOW_BASE_PIXELS: f32 = 16.0;
/// Lower clamp for the depth-based pixel scale.
pub const HAIR_SHADOW_MIN_PIXEL_SCALE: f32 = 0.5;
/// Upper clamp for the depth-based pixel scale.
pub const HAIR_SHADOW_MAX_PIXEL_SCALE: f32 = 2.0;
/// Reverse-Z depth bias: the mask sample must be closer than the fragment.
pub const HAIR_SHADOW_DEPTH_BIAS: f32 = 1e-4;
/// Maximum hair shadow strength (0..=1) blended into the face color.
pub const HAIR_SHADOW_STRENGTH: f32 = 0.65;
/// Mask coverage at which the shadow starts to appear.
pub const HAIR_SHADOW_MIN_COVERAGE: f32 = 0.25;
/// Mask coverage at which the shadow reaches its full configured strength.
pub const HAIR_SHADOW_FULL_COVERAGE: f32 = 0.75;
/// Linear tint multiplied into the face color at full hair shadow.
pub const HAIR_SHADOW_TINT: [f32; 3] = [0.35, 0.32, 0.45];
/// Linear multiply color output by the proxy shadow shader.
pub const HAIR_SHADOW_PROXY_COLOR: [f32; 3] = [0.52, 0.50, 0.62];

/// Per-camera hair shadow feature plan derived from the quality grade and
/// camera preset switch.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component)]
pub struct HairShadowPlan {
    /// Screen-space `HairMaskPass` + main material sampling enabled.
    pub screen_space_hair_shadow: bool,
    /// `AnimeHairShadowProxy` multiply-blend proxy pass enabled.
    pub proxy_hair_shadow: bool,
}

/// Whether the quality grade allows the proxy hair shadow pass.
///
/// `PcHigh` and `MobileMedium` enable proxy meshes when present; `WebLow`
/// disables all hair shadow features.
pub const fn quality_supports_hair_shadow_proxy(quality: AnimeQualityPreset) -> bool {
    !matches!(quality, AnimeQualityPreset::WebLow)
}

/// Resolve the hair shadow plan for a camera.
///
/// The camera preset boolean can only disable features; it never enables them
/// beyond the quality grade matrix.
pub const fn hair_shadow_plan(quality: AnimeQualityPreset, camera_enabled: bool) -> HairShadowPlan {
    HairShadowPlan {
        screen_space_hair_shadow: camera_enabled && quality.supports_hair_shadow(),
        proxy_hair_shadow: camera_enabled && quality_supports_hair_shadow_proxy(quality),
    }
}

/// Whether the per-camera `R8Unorm` mask target must be (re)created.
///
/// Disabled cameras never request a texture even when a previous size exists.
pub fn hair_mask_target_requires_rebuild(
    previous_size: Option<UVec2>,
    desired_size: UVec2,
    enabled: bool,
) -> bool {
    enabled && previous_size != Some(desired_size)
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

/// Clamp view-space depth into the pixel-offset scale range.
pub fn hair_shadow_pixel_scale(view_depth: f32) -> f32 {
    let depth = finite_or(view_depth, HAIR_SHADOW_REFERENCE_DEPTH).max(0.0);
    (depth / HAIR_SHADOW_REFERENCE_DEPTH)
        .clamp(HAIR_SHADOW_MIN_PIXEL_SCALE, HAIR_SHADOW_MAX_PIXEL_SCALE)
}

/// Project a view-space light direction onto screen pixel XY and normalize it.
///
/// View space has `+Y` up while screen pixel space has `+Y` down, so the Y
/// component is flipped. Falls back to screen down `(0, 1)` when the
/// projection is degenerate.
pub fn hair_shadow_screen_direction(light_dir_view: [f32; 3]) -> [f32; 2] {
    let x = finite_or(light_dir_view[0], 0.0);
    let y = -finite_or(light_dir_view[1], 0.0);
    let len = (x * x + y * y).sqrt();
    if len <= 1e-4 {
        [0.0, 1.0]
    } else {
        [x / len, y / len]
    }
}

/// Screen-space pixel offset toward the light for a fragment at `view_depth`.
pub fn hair_shadow_offset_pixels(view_depth: f32, light_dir_view: [f32; 3]) -> [f32; 2] {
    let dir = hair_shadow_screen_direction(light_dir_view);
    let pixels = HAIR_SHADOW_BASE_PIXELS * hair_shadow_pixel_scale(view_depth);
    [dir[0] * pixels, dir[1] * pixels]
}

/// Offset sample pixel coordinate clamped to the viewport bounds.
pub fn hair_shadow_sample_pixel(
    frag_pixel: [f32; 2],
    viewport_size: [f32; 2],
    offset_pixels: [f32; 2],
) -> [f32; 2] {
    let max_x = (finite_or(viewport_size[0], 1.0) - 1.0).max(0.0);
    let max_y = (finite_or(viewport_size[1], 1.0) - 1.0).max(0.0);
    [
        (frag_pixel[0] + offset_pixels[0]).clamp(0.0, max_x),
        (frag_pixel[1] + offset_pixels[1]).clamp(0.0, max_y),
    ]
}

/// Offset sample UV (`pixel / viewport_size`).
pub fn hair_shadow_sample_uv(
    frag_pixel: [f32; 2],
    viewport_size: [f32; 2],
    offset_pixels: [f32; 2],
) -> [f32; 2] {
    let size = [
        finite_or(viewport_size[0], 1.0).max(1.0),
        finite_or(viewport_size[1], 1.0).max(1.0),
    ];
    let pixel = hair_shadow_sample_pixel(frag_pixel, size, offset_pixels);
    [pixel[0] / size[0], pixel[1] / size[1]]
}

/// Reverse-Z depth test: in Bevy 0.20 near is `1.0` and far is `0.0`, so a
/// closer occluder has a *greater* depth value than the face fragment.
pub fn hair_shadow_depth_occludes(current_depth: f32, sample_depth: f32) -> bool {
    if !current_depth.is_finite() || !sample_depth.is_finite() {
        return false;
    }
    sample_depth > current_depth + HAIR_SHADOW_DEPTH_BIAS
}

/// Final hair shadow factor in `[0, 1]` (already multiplied by
/// [`HAIR_SHADOW_STRENGTH`]) for a mask sample.
pub fn hair_shadow_factor(coverage: f32, current_depth: f32, sample_depth: f32) -> f32 {
    if !coverage.is_finite() || coverage <= HAIR_SHADOW_MIN_COVERAGE {
        return 0.0;
    }
    if !hair_shadow_depth_occludes(current_depth, sample_depth) {
        return 0.0;
    }
    let t = ((coverage - HAIR_SHADOW_MIN_COVERAGE)
        / (HAIR_SHADOW_FULL_COVERAGE - HAIR_SHADOW_MIN_COVERAGE))
        .clamp(0.0, 1.0);
    let smooth = t * t * (3.0 - 2.0 * t);
    smooth * HAIR_SHADOW_STRENGTH
}

// ---------------------------------------------------------------------------
// Main-world camera setup and extraction
// ---------------------------------------------------------------------------

/// Ensures cameras expose the extra view binding slot needed by the hair mask
/// (`ScreenSpaceTransmission` with `steps: 0`, so Bevy's own transmission
/// texture preparation never runs) and records each camera's
/// [`HairShadowPlan`].
#[allow(clippy::type_complexity)]
fn ensure_hair_shadow_camera_setup(
    mut commands: Commands,
    global_quality: Option<Res<AnimeQualityPreset>>,
    cameras: Query<
        (
            Entity,
            Option<&AnimeCameraPreset>,
            Option<&AnimeQualityPreset>,
            Option<&HairShadowPlan>,
            Has<ScreenSpaceTransmission>,
        ),
        With<Camera3d>,
    >,
) {
    let fallback_quality = global_quality.map(|q| *q).unwrap_or_default();
    for (entity, preset, camera_quality, existing_plan, has_transmission) in &cameras {
        let quality = camera_quality.copied().unwrap_or(fallback_quality);
        let camera_enabled = preset.is_none_or(|preset| preset.enable_hair_shadow);
        let plan = hair_shadow_plan(quality, camera_enabled);
        let mut entity_commands = commands.entity(entity);
        if existing_plan != Some(&plan) {
            entity_commands.insert(plan);
        }
        // Keep the view layout compatible with the material HAIR_SHADOW
        // branch whenever the global feature is enabled, even if this camera
        // skips the mask pass. `steps = 0` prevents Bevy's transmission pass
        // from overwriting the hair mask texture.
        let needs_transmission_slot =
            plan.screen_space_hair_shadow || crate::global_render_features().hair_shadow;
        if needs_transmission_slot && !has_transmission {
            entity_commands.insert(ScreenSpaceTransmission {
                steps: 0,
                ..Default::default()
            });
        }
    }
}

#[derive(Resource, Default, Deref, DerefMut)]
struct HairShadowCameraPlans(HashMap<MainEntity, HairShadowPlan>);

fn extract_hair_shadow_camera_plans(
    mut plans: ResMut<HairShadowCameraPlans>,
    cameras: Extract<Query<(Entity, &HairShadowPlan), With<Camera3d>>>,
) {
    plans.clear();
    for (entity, plan) in &cameras {
        plans.insert(MainEntity::from(entity), *plan);
    }
}

// ---------------------------------------------------------------------------
// Plugin
// ---------------------------------------------------------------------------

/// Standalone plugin mounting the hair mask and proxy shadow passes.
///
/// Safe under `MinimalPlugins`: without an `AssetServer`/`RenderApp` it only
/// registers component types and the camera setup system.
#[derive(Default)]
pub struct HairShadowPlugin;

impl Plugin for HairShadowPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<AnimeHairPart>()
            .register_type::<AnimeHairShadowProxy>()
            .register_type::<HairShadowPlan>()
            .add_systems(
                PostUpdate,
                (
                    ensure_hair_shadow_camera_setup,
                    ensure_hair_shadow_no_automatic_batching,
                ),
            );

        if !app.world().contains_resource::<AssetServer>() {
            return;
        }
        crate::register_embedded_shaders(app);

        if app.get_sub_app(RenderApp).is_none() {
            return;
        }
        app.add_plugins(BinnedRenderPhasePlugin::<HairMaskPhase, MeshPipeline>::new(
            RenderDebugFlags::default(),
        ));
        app.add_plugins(
            BinnedRenderPhasePlugin::<HairShadowProxyPhase, MeshPipeline>::new(
                RenderDebugFlags::default(),
            ),
        );

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_resource::<DrawFunctions<HairMaskPhase>>()
            .add_render_command::<HairMaskPhase, DrawHairMask>()
            .init_resource::<DrawFunctions<HairShadowProxyPhase>>()
            .add_render_command::<HairShadowProxyPhase, DrawHairShadowProxy>()
            .init_gpu_resource::<RenderHairMaskEntities>()
            .init_gpu_resource::<RenderHairShadowProxyEntities>()
            .init_gpu_resource::<QueuedHairMaskEntities>()
            .init_gpu_resource::<QueuedHairShadowProxyEntities>()
            .init_gpu_resource::<HairMaskTargets>()
            .init_gpu_resource::<HairShadowCameraPlans>()
            .init_gpu_resource::<SpecializedMeshPipelines<HairMaskPipeline>>()
            .init_gpu_resource::<SpecializedMeshPipelines<HairShadowProxyPipeline>>()
            .add_systems(
                RenderStartup,
                init_hair_shadow_pipelines.after(MeshPipelineSystems),
            )
            .add_systems(
                ExtractSchedule,
                (
                    extract_hair_shadow_camera_plans,
                    extract_hair_shadow_entities,
                    extract_hair_shadow_phases,
                ),
            )
            .add_systems(
                Render,
                prepare_hair_mask_targets
                    .in_set(RenderSystems::PrepareResources)
                    .before(RenderSystems::PrepareBindGroups),
            )
            .add_systems(
                Render,
                (queue_hair_mask_meshes, queue_hair_shadow_proxy_meshes)
                    .in_set(RenderSystems::QueueMeshes),
            );

        if render_app.get_schedule(Core3d).is_none() {
            return;
        }
        render_app.configure_sets(
            Core3d,
            AnimeRenderSet::PrepassHairMask
                .after(Core3dSystems::Prepass)
                .before(Core3dSystems::MainPass),
        );
        render_app.configure_sets(
            Core3d,
            AnimeRenderSet::ShadowFeatures
                .after(Core3dSystems::MainPass)
                .after(AnimeRenderSet::EyebrowOverlay)
                .before(Core3dSystems::PostProcess),
        );
        render_app.add_systems(
            Core3d,
            hair_mask_pass.in_set(AnimeRenderSet::PrepassHairMask),
        );
        render_app.add_systems(
            Core3d,
            hair_shadow_proxy_pass.in_set(AnimeRenderSet::ShadowFeatures),
        );
    }
}

// ---------------------------------------------------------------------------
// Resources
// ---------------------------------------------------------------------------

#[derive(Resource, Default, Deref, DerefMut)]
struct RenderHairMaskEntities(MainEntityHashSet);

#[derive(Resource, Default, Deref, DerefMut)]
struct RenderHairShadowProxyEntities(MainEntityHashSet);

#[derive(Clone, Debug, PartialEq, Eq)]
struct HairShadowQueuedState {
    pipeline: CachedRenderPipelineId,
    layout: MeshVertexBufferLayoutRef,
    asset_id: UntypedAssetId,
    slabs: MeshSlabs,
    uniform_index: InputUniformIndex,
}

#[derive(Resource, Default, Deref, DerefMut)]
struct QueuedHairMaskEntities(
    HashMap<RetainedViewEntity, HashMap<MainEntity, HairShadowQueuedState>>,
);

#[derive(Resource, Default, Deref, DerefMut)]
struct QueuedHairShadowProxyEntities(
    HashMap<RetainedViewEntity, HashMap<MainEntity, HairShadowQueuedState>>,
);

struct HairMaskTarget {
    size: UVec2,
    /// Final mask texture bound into the shared view bind group.
    texture: Texture,
    view: TextureView,
    /// Scratch color target for the mask render pass. Rendering into the
    /// bound texture would conflict with its sampled usage in the same pass.
    scratch_texture: Texture,
    scratch_view: TextureView,
    sampler: Sampler,
}

#[derive(Resource, Default, Deref, DerefMut)]
struct HairMaskTargets(HashMap<RetainedViewEntity, HairMaskTarget>);

#[derive(Resource, Clone)]
struct HairMaskPipeline {
    mesh_pipeline: MeshPipeline,
    shader: Handle<Shader>,
}

#[derive(Resource, Clone)]
struct HairShadowProxyPipeline {
    mesh_pipeline: MeshPipeline,
    shader: Handle<Shader>,
}

// ---------------------------------------------------------------------------
// Pipelines
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct HairMaskKey {
    mesh_key: MeshPipelineKey,
}

impl SpecializedMeshPipeline for HairMaskPipeline {
    type Key = HairMaskKey;

    fn specialize(
        &self,
        key: Self::Key,
        layout: &MeshVertexBufferLayoutRef,
    ) -> Result<RenderPipelineDescriptor, SpecializedMeshPipelineError> {
        let mut descriptor = self.mesh_pipeline.specialize(key.mesh_key, layout)?;
        descriptor.label = Some("hair_mask_pipeline".into());
        descriptor.vertex.shader = self.shader.clone();
        descriptor.vertex.entry_point = Some("vertex".into());
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader = self.shader.clone();
            fragment.entry_point = Some("fragment".into());
            for target in &mut fragment.targets {
                if let Some(target) = target.as_mut() {
                    target.format = HAIR_MASK_FORMAT;
                    target.blend = None;
                    target.write_mask = ColorWrites::RED;
                }
            }
        }
        // Depth-test the mask against the scene DepthPrepass (reverse-Z:
        // closer surfaces have a greater depth value). Hair fragments that
        // are behind the face (or any other opaque surface) must not write
        // coverage into the mask, otherwise hidden back hair would leak a
        // false shadow onto the face. Depth writes stay disabled so the
        // prepass depth buffer is preserved for MainPass / contact shadows.
        if let Some(depth_stencil) = descriptor.depth_stencil.as_mut() {
            depth_stencil.depth_write_enabled = Some(false);
            depth_stencil.depth_compare = Some(CompareFunction::GreaterEqual);
        }
        descriptor.primitive.cull_mode = None;
        Ok(descriptor)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct HairShadowProxyKey {
    mesh_key: MeshPipelineKey,
}

impl SpecializedMeshPipeline for HairShadowProxyPipeline {
    type Key = HairShadowProxyKey;

    fn specialize(
        &self,
        key: Self::Key,
        layout: &MeshVertexBufferLayoutRef,
    ) -> Result<RenderPipelineDescriptor, SpecializedMeshPipelineError> {
        let mut descriptor = self.mesh_pipeline.specialize(key.mesh_key, layout)?;
        descriptor.label = Some("hair_shadow_proxy_pipeline".into());
        descriptor.vertex.shader = self.shader.clone();
        descriptor.vertex.entry_point = Some("vertex".into());
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader = self.shader.clone();
            fragment.entry_point = Some("fragment".into());
            for target in &mut fragment.targets {
                if let Some(target) = target.as_mut() {
                    // Multiply blend: dst * src + dst * 0.
                    target.blend = Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::Dst,
                            dst_factor: BlendFactor::Zero,
                            operation: BlendOperation::Add,
                        },
                        alpha: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::Zero,
                            operation: BlendOperation::Add,
                        },
                    });
                    target.write_mask = ColorWrites::ALL;
                }
            }
        }
        if let Some(depth_stencil) = descriptor.depth_stencil.as_mut() {
            depth_stencil.depth_write_enabled = Some(false);
            depth_stencil.depth_compare = Some(CompareFunction::GreaterEqual);
        }
        descriptor.primitive.cull_mode = None;
        Ok(descriptor)
    }
}

fn init_hair_shadow_pipelines(
    mut commands: Commands,
    mesh_pipeline: Res<MeshPipeline>,
    asset_server: Res<AssetServer>,
) {
    let hair_mask_shader = asset_server.load(ANIME_HAIR_MASK_SHADER_PATH);
    commands.insert_resource(HairMaskPipeline {
        mesh_pipeline: mesh_pipeline.clone(),
        shader: hair_mask_shader,
    });
    let proxy_shader = asset_server.load(ANIME_HAIR_SHADOW_PROXY_SHADER_PATH);
    commands.insert_resource(HairShadowProxyPipeline {
        mesh_pipeline: mesh_pipeline.clone(),
        shader: proxy_shader,
    });
}

// ---------------------------------------------------------------------------
// Binned phases
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HairShadowBatchSetKey {
    pub pipeline: CachedRenderPipelineId,
    pub draw_function: DrawFunctionId,
    pub slabs: MeshSlabs,
}

impl PhaseItemBatchSetKey for HairShadowBatchSetKey {
    fn indexed(&self) -> bool {
        self.slabs.index_slab_id.is_some()
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HairMaskBinKey {
    pub asset_id: UntypedAssetId,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HairShadowProxyBinKey {
    pub asset_id: UntypedAssetId,
}

pub struct HairMaskPhase {
    pub batch_set_key: HairShadowBatchSetKey,
    pub bin_key: HairMaskBinKey,
    pub representative_entity: (Entity, MainEntity),
    pub batch_range: Range<u32>,
    pub extra_index: PhaseItemExtraIndex,
}

pub struct HairShadowProxyPhase {
    pub batch_set_key: HairShadowBatchSetKey,
    pub bin_key: HairShadowProxyBinKey,
    pub representative_entity: (Entity, MainEntity),
    pub batch_range: Range<u32>,
    pub extra_index: PhaseItemExtraIndex,
}

macro_rules! impl_hair_shadow_phase_item {
    ($phase:ident, $bin:ident) => {
        impl PhaseItem for $phase {
            fn entity(&self) -> Entity {
                self.representative_entity.0
            }

            fn main_entity(&self) -> MainEntity {
                self.representative_entity.1
            }

            fn draw_function(&self) -> DrawFunctionId {
                self.batch_set_key.draw_function
            }

            fn batch_range(&self) -> &Range<u32> {
                &self.batch_range
            }

            fn batch_range_mut(&mut self) -> &mut Range<u32> {
                &mut self.batch_range
            }

            fn extra_index(&self) -> PhaseItemExtraIndex {
                self.extra_index.clone()
            }

            fn batch_range_and_extra_index_mut(
                &mut self,
            ) -> (&mut Range<u32>, &mut PhaseItemExtraIndex) {
                (&mut self.batch_range, &mut self.extra_index)
            }
        }

        impl CachedRenderPipelinePhaseItem for $phase {
            fn cached_pipeline(&self) -> CachedRenderPipelineId {
                self.batch_set_key.pipeline
            }
        }

        impl BinnedPhaseItem for $phase {
            type BinKey = $bin;
            type BatchSetKey = HairShadowBatchSetKey;

            fn new(
                batch_set_key: Self::BatchSetKey,
                bin_key: Self::BinKey,
                representative_entity: (Entity, MainEntity),
                batch_range: Range<u32>,
                extra_index: PhaseItemExtraIndex,
            ) -> Self {
                Self {
                    batch_set_key,
                    bin_key,
                    representative_entity,
                    batch_range,
                    extra_index,
                }
            }
        }
    };
}

impl_hair_shadow_phase_item!(HairMaskPhase, HairMaskBinKey);
impl_hair_shadow_phase_item!(HairShadowProxyPhase, HairShadowProxyBinKey);

type DrawHairMask = (
    SetItemPipeline,
    SetMeshViewBindGroup<0>,
    SetMeshViewBindingArrayBindGroup<1>,
    SetMeshBindGroup<2>,
    DrawMesh,
);

type DrawHairShadowProxy = (
    SetItemPipeline,
    SetMeshViewBindGroup<0>,
    SetMeshViewBindingArrayBindGroup<1>,
    SetMeshBindGroup<2>,
    DrawMesh,
);

// ---------------------------------------------------------------------------
// Extraction / preparation / queueing
// ---------------------------------------------------------------------------

#[allow(clippy::type_complexity)]
fn extract_hair_shadow_entities(
    mut mask_entities: ResMut<RenderHairMaskEntities>,
    mut proxy_entities: ResMut<RenderHairShadowProxyEntities>,
    query: Extract<
        Query<
            (
                Entity,
                &ViewVisibility,
                Has<AnimeHairPart>,
                Has<AnimeHairShadowProxy>,
            ),
            With<Mesh3d>,
        >,
    >,
) {
    mask_entities.clear();
    proxy_entities.clear();
    for (entity, visibility, has_hair_part, has_proxy) in &query {
        if !visibility.get() {
            continue;
        }
        let main_entity = MainEntity::from(entity);
        if has_hair_part {
            mask_entities.insert(main_entity);
        }
        if has_proxy {
            proxy_entities.insert(main_entity);
        }
    }
}

#[allow(clippy::type_complexity)]
fn extract_hair_shadow_phases(
    mut mask_phases: ResMut<ViewBinnedRenderPhases<HairMaskPhase>>,
    mut proxy_phases: ResMut<ViewBinnedRenderPhases<HairShadowProxyPhase>>,
    mut queued_mask: ResMut<QueuedHairMaskEntities>,
    mut queued_proxy: ResMut<QueuedHairShadowProxyEntities>,
    cameras: Extract<Query<(Entity, &Camera, Has<NoIndirectDrawing>), With<Camera3d>>>,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
) {
    let mut live_views = MainEntityHashSet::default();
    for (main_entity, camera, no_indirect_drawing) in &cameras {
        if !camera.is_active {
            continue;
        }
        let gpu_preprocessing_mode = gpu_preprocessing_support.min(if no_indirect_drawing {
            GpuPreprocessingMode::PreprocessingOnly
        } else {
            GpuPreprocessingMode::Culling
        });
        let retained_view_entity = RetainedViewEntity::new(main_entity.into(), None, 0);
        mask_phases.prepare_for_new_frame(retained_view_entity, gpu_preprocessing_mode);
        proxy_phases.prepare_for_new_frame(retained_view_entity, gpu_preprocessing_mode);
        live_views.insert(MainEntity::from(main_entity));
    }
    queued_mask.retain(|view, _| live_views.contains(&view.main_entity));
    queued_proxy.retain(|view, _| live_views.contains(&view.main_entity));
    mask_phases.retain(|view, _| live_views.contains(&view.main_entity));
    proxy_phases.retain(|view, _| live_views.contains(&view.main_entity));
}

#[allow(clippy::too_many_arguments)]
fn prepare_hair_mask_targets(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    plans: Res<HairShadowCameraPlans>,
    mut targets: ResMut<HairMaskTargets>,
    views: Query<(Entity, &ExtractedView, &ExtractedCamera)>,
) {
    let mut live_views = HashSet::new();
    for (entity, view, _camera) in &views {
        let retained_view = view.retained_view_entity;
        live_views.insert(retained_view);
        let plan = plans
            .get(&retained_view.main_entity)
            .copied()
            .unwrap_or_default();
        let size = UVec2::new(view.viewport.z.max(1), view.viewport.w.max(1));
        let previous_size = targets.get(&retained_view).map(|target| target.size);
        if !plan.screen_space_hair_shadow {
            targets.0.remove(&retained_view);
            commands.entity(entity).remove::<ViewTransmissionTexture>();
            continue;
        }
        if hair_mask_target_requires_rebuild(previous_size, size, true) {
            let extent = Extent3d {
                width: size.x,
                height: size.y,
                depth_or_array_layers: 1,
            };
            let texture = render_device.create_texture(&TextureDescriptor {
                label: Some("hair_mask_r8_texture"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: HAIR_MASK_FORMAT,
                usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view_tex = texture.create_view(&Default::default());
            let scratch_texture = render_device.create_texture(&TextureDescriptor {
                label: Some("hair_mask_r8_scratch_texture"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: HAIR_MASK_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let scratch_view = scratch_texture.create_view(&Default::default());
            let sampler = render_device.create_sampler(&SamplerDescriptor {
                label: Some("hair_mask_sampler"),
                address_mode_u: AddressMode::ClampToEdge,
                address_mode_v: AddressMode::ClampToEdge,
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: MipmapFilterMode::Nearest,
                ..Default::default()
            });
            targets.0.insert(
                retained_view,
                HairMaskTarget {
                    size,
                    texture,
                    view: view_tex,
                    scratch_texture,
                    scratch_view,
                    sampler,
                },
            );
        }
        if let Some(target) = targets.get(&retained_view) {
            commands.entity(entity).insert(ViewTransmissionTexture {
                texture: target.texture.clone(),
                view: target.view.clone(),
                sampler: target.sampler.clone(),
            });
        }
    }
    targets.0.retain(|view, _| live_views.contains(view));
}

#[allow(clippy::too_many_arguments)]
fn queue_hair_mask_meshes(
    mask_entities: Res<RenderHairMaskEntities>,
    plans: Res<HairShadowCameraPlans>,
    render_mesh_instances: Res<RenderMeshInstances>,
    render_meshes: Res<RenderAssets<RenderMesh>>,
    mesh_allocator: Res<MeshAllocator>,
    view_key_cache: Res<ViewKeyCache>,
    hair_mask_pipeline: Res<HairMaskPipeline>,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedMeshPipelines<HairMaskPipeline>>,
    draw_functions: Res<DrawFunctions<HairMaskPhase>>,
    mut mask_phases: ResMut<ViewBinnedRenderPhases<HairMaskPhase>>,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut queued_entities: ResMut<QueuedHairMaskEntities>,
    views: Query<(&ExtractedView, &RenderVisibleEntities)>,
) {
    let draw_function = draw_functions.read().id::<DrawHairMask>();
    for (view, visible_entities) in &views {
        let retained_view = view.retained_view_entity;
        let plan = plans
            .get(&retained_view.main_entity)
            .copied()
            .unwrap_or_default();
        if !plan.screen_space_hair_shadow {
            if let Some(phase) = mask_phases.get_mut(&retained_view)
                && let Some(previous) = queued_entities.remove(&retained_view)
            {
                for (main_entity, _) in previous {
                    phase.remove(main_entity);
                }
            }
            continue;
        }
        let Some(phase) = mask_phases.get_mut(&retained_view) else {
            continue;
        };
        let Some(view_key) = view_key_cache.get(&retained_view) else {
            continue;
        };
        let Some(mesh_class) = visible_entities.get::<Mesh3d>() else {
            continue;
        };

        let visible_mask_entities: Vec<(Entity, MainEntity)> = mesh_class
            .entities_cpu_culling
            .iter()
            .copied()
            .chain(
                mesh_class
                    .entities_gpu_culling
                    .iter()
                    .map(|(&main_entity, &render_entity)| (render_entity, main_entity)),
            )
            .filter(|&(_, main_entity)| mask_entities.contains(&main_entity))
            .collect();

        let previous = queued_entities.entry(retained_view).or_default();
        let previous_snapshot: Vec<MainEntity> = previous.keys().copied().collect();
        for main_entity in previous_snapshot {
            if !visible_mask_entities
                .iter()
                .any(|&(_, visible)| visible == main_entity)
            {
                phase.remove(main_entity);
                previous.remove(&main_entity);
            }
        }

        for (render_entity, main_entity) in visible_mask_entities {
            let new_state = (|| -> Option<HairShadowQueuedState> {
                let mesh_instance = render_mesh_instances.render_mesh_queue_data(main_entity)?;
                let mesh = render_meshes.get(mesh_instance.mesh_asset_id())?;
                let slabs = mesh_allocator.mesh_slabs(&mesh_instance.mesh_asset_id())?;
                let mesh_key = *view_key | MeshPipelineKey::from_bits_retain(mesh.key_bits.bits());
                let pipeline_id = match pipelines.specialize(
                    &pipeline_cache,
                    &hair_mask_pipeline,
                    HairMaskKey { mesh_key },
                    &mesh.layout,
                ) {
                    Ok(pipeline_id) => pipeline_id,
                    Err(err) => {
                        error!("hair mask pipeline specialization failed: {err}");
                        return None;
                    }
                };
                Some(HairShadowQueuedState {
                    pipeline: pipeline_id,
                    layout: mesh.layout.clone(),
                    asset_id: mesh_instance.mesh_asset_id().untyped(),
                    slabs,
                    uniform_index: mesh_instance.current_uniform_index,
                })
            })();
            let Some(new_state) = new_state else {
                if previous.remove(&main_entity).is_some() {
                    phase.remove(main_entity);
                }
                continue;
            };
            if previous.get(&main_entity) == Some(&new_state) {
                continue;
            }
            if previous.contains_key(&main_entity) {
                phase.remove(main_entity);
            }
            phase.add(
                HairShadowBatchSetKey {
                    pipeline: new_state.pipeline,
                    draw_function,
                    slabs: new_state.slabs,
                },
                HairMaskBinKey {
                    asset_id: new_state.asset_id,
                },
                (render_entity, main_entity),
                new_state.uniform_index,
                BinnedRenderPhaseType::mesh(false, &gpu_preprocessing_support),
            );
            previous.insert(main_entity, new_state);
        }
    }
    let live_views: Vec<RetainedViewEntity> = views
        .iter()
        .map(|(view, _)| view.retained_view_entity)
        .collect();
    queued_entities.retain(|view, _| live_views.contains(view));
}

#[allow(clippy::too_many_arguments)]
fn queue_hair_shadow_proxy_meshes(
    proxy_entities: Res<RenderHairShadowProxyEntities>,
    plans: Res<HairShadowCameraPlans>,
    render_mesh_instances: Res<RenderMeshInstances>,
    render_meshes: Res<RenderAssets<RenderMesh>>,
    mesh_allocator: Res<MeshAllocator>,
    view_key_cache: Res<ViewKeyCache>,
    proxy_pipeline: Res<HairShadowProxyPipeline>,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedMeshPipelines<HairShadowProxyPipeline>>,
    draw_functions: Res<DrawFunctions<HairShadowProxyPhase>>,
    mut proxy_phases: ResMut<ViewBinnedRenderPhases<HairShadowProxyPhase>>,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut queued_entities: ResMut<QueuedHairShadowProxyEntities>,
    views: Query<(&ExtractedView, &RenderVisibleEntities)>,
) {
    let draw_function = draw_functions.read().id::<DrawHairShadowProxy>();
    for (view, visible_entities) in &views {
        let retained_view = view.retained_view_entity;
        let plan = plans
            .get(&retained_view.main_entity)
            .copied()
            .unwrap_or_default();
        if !plan.proxy_hair_shadow {
            if let Some(phase) = proxy_phases.get_mut(&retained_view)
                && let Some(previous) = queued_entities.remove(&retained_view)
            {
                for (main_entity, _) in previous {
                    phase.remove(main_entity);
                }
            }
            continue;
        }
        let Some(phase) = proxy_phases.get_mut(&retained_view) else {
            continue;
        };
        let Some(view_key) = view_key_cache.get(&retained_view) else {
            continue;
        };
        let Some(mesh_class) = visible_entities.get::<Mesh3d>() else {
            continue;
        };

        let visible_proxy_entities: Vec<(Entity, MainEntity)> = mesh_class
            .entities_cpu_culling
            .iter()
            .copied()
            .chain(
                mesh_class
                    .entities_gpu_culling
                    .iter()
                    .map(|(&main_entity, &render_entity)| (render_entity, main_entity)),
            )
            .filter(|&(_, main_entity)| proxy_entities.contains(&main_entity))
            .collect();

        let previous = queued_entities.entry(retained_view).or_default();
        let previous_snapshot: Vec<MainEntity> = previous.keys().copied().collect();
        for main_entity in previous_snapshot {
            if !visible_proxy_entities
                .iter()
                .any(|&(_, visible)| visible == main_entity)
            {
                phase.remove(main_entity);
                previous.remove(&main_entity);
            }
        }

        for (render_entity, main_entity) in visible_proxy_entities {
            let new_state = (|| -> Option<HairShadowQueuedState> {
                let mesh_instance = render_mesh_instances.render_mesh_queue_data(main_entity)?;
                let mesh = render_meshes.get(mesh_instance.mesh_asset_id())?;
                let slabs = mesh_allocator.mesh_slabs(&mesh_instance.mesh_asset_id())?;
                let mesh_key = *view_key | MeshPipelineKey::from_bits_retain(mesh.key_bits.bits());
                let pipeline_id = match pipelines.specialize(
                    &pipeline_cache,
                    &proxy_pipeline,
                    HairShadowProxyKey { mesh_key },
                    &mesh.layout,
                ) {
                    Ok(pipeline_id) => pipeline_id,
                    Err(err) => {
                        error!("hair shadow proxy pipeline specialization failed: {err}");
                        return None;
                    }
                };
                Some(HairShadowQueuedState {
                    pipeline: pipeline_id,
                    layout: mesh.layout.clone(),
                    asset_id: mesh_instance.mesh_asset_id().untyped(),
                    slabs,
                    uniform_index: mesh_instance.current_uniform_index,
                })
            })();
            let Some(new_state) = new_state else {
                if previous.remove(&main_entity).is_some() {
                    phase.remove(main_entity);
                }
                continue;
            };
            if previous.get(&main_entity) == Some(&new_state) {
                continue;
            }
            if previous.contains_key(&main_entity) {
                phase.remove(main_entity);
            }
            phase.add(
                HairShadowBatchSetKey {
                    pipeline: new_state.pipeline,
                    draw_function,
                    slabs: new_state.slabs,
                },
                HairShadowProxyBinKey {
                    asset_id: new_state.asset_id,
                },
                (render_entity, main_entity),
                new_state.uniform_index,
                BinnedRenderPhaseType::mesh(false, &gpu_preprocessing_support),
            );
            previous.insert(main_entity, new_state);
        }
    }
    let live_views: Vec<RetainedViewEntity> = views
        .iter()
        .map(|(view, _)| view.retained_view_entity)
        .collect();
    queued_entities.retain(|view, _| live_views.contains(view));
}

// ---------------------------------------------------------------------------
// Render passes
// ---------------------------------------------------------------------------

fn hair_mask_pass(
    world: &World,
    view: ViewQuery<(&ExtractedCamera, &ExtractedView, &ViewDepthStencilTexture)>,
    targets: Res<HairMaskTargets>,
    mask_phases: Res<ViewBinnedRenderPhases<HairMaskPhase>>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();
    let (camera, extracted_view, depth) = view.into_inner();
    let Some(target) = targets.get(&extracted_view.retained_view_entity) else {
        return;
    };
    let Some(mask_phase) = mask_phases.get(&extracted_view.retained_view_entity) else {
        return;
    };
    if mask_phase.is_empty() {
        return;
    }

    {
        let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("hair_mask_pass"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &target.scratch_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Default::default()),
                    store: StoreOp::Store,
                },
            })],
            // Load (never clear) and store the shared prepass depth so the
            // GreaterEqual mask pipeline can reject hair hidden behind the
            // face while preserving the depth buffer for later passes.
            depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        if let Some(viewport) = camera.viewport.as_ref() {
            render_pass.set_camera_viewport(viewport);
        }
        if let Err(err) = mask_phase.render(&mut render_pass, world, view_entity) {
            error!("Error encountered while rendering the hair mask phase: {err:?}");
        }
    }

    // Copy the scratch mask into the sampled view-transmission texture; the
    // bound mask texture cannot be a render attachment in the same pass that
    // binds it as a sampled resource.
    ctx.command_encoder().copy_texture_to_texture(
        target.scratch_texture.as_image_copy(),
        target.texture.as_image_copy(),
        Extent3d {
            width: target.size.x,
            height: target.size.y,
            depth_or_array_layers: 1,
        },
    );
}

fn hair_shadow_proxy_pass(
    world: &World,
    view: ViewQuery<(
        &ExtractedCamera,
        &ExtractedView,
        &ViewTarget,
        &ViewDepthStencilTexture,
    )>,
    plans: Res<HairShadowCameraPlans>,
    proxy_phases: Res<ViewBinnedRenderPhases<HairShadowProxyPhase>>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();
    let (camera, extracted_view, target, depth) = view.into_inner();
    let retained_view = extracted_view.retained_view_entity;
    if !plans
        .get(&retained_view.main_entity)
        .copied()
        .unwrap_or_default()
        .proxy_hair_shadow
    {
        return;
    }
    let Some(proxy_phase) = proxy_phases.get(&retained_view) else {
        return;
    };
    if proxy_phase.is_empty() {
        return;
    }

    let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("hair_shadow_proxy_pass"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some(viewport) = camera.viewport.as_ref() {
        render_pass.set_camera_viewport(viewport);
    }
    if let Err(err) = proxy_phase.render(&mut render_pass, world, view_entity) {
        error!("Error encountered while rendering the hair shadow proxy phase: {err:?}");
    }
}

#[allow(clippy::type_complexity)]
fn ensure_hair_shadow_no_automatic_batching(
    mut commands: Commands,
    entities: Query<
        Entity,
        (
            Or<(With<AnimeHairPart>, With<AnimeHairShadowProxy>)>,
            Without<NoAutomaticBatching>,
        ),
    >,
) {
    for entity in &entities {
        commands.entity(entity).try_insert(NoAutomaticBatching);
    }
}
