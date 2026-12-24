//! Independent depth-stencil eyebrow-through-bangs overlay pass (`FACE-01`).
//!
//! [`EyebrowOverlayPlugin`] mounts a custom `Core3d` render-graph system in
//! [`AnimeRenderSet::EyebrowOverlay`] (after `MainPass` and
//! [`AnimeRenderSet::Outline`], before [`AnimeRenderSet::ShadowFeatures`] and
//! `Core3dSystems::PostProcess`). The pass owns a camera-resolution
//! depth-stencil target (never touching the main 3D `Depth32Float` depth) and
//! runs in two sub-stages per architecture §5:
//!
//! 1. **Mask stage** (depth-stencil only, no color attachment). Clears the
//!    reverse-Z depth to `0.0` and stencil to `0`. Every visible opaque mesh
//!    except [`AnimeEyebrowOverlay`] writes depth without stencil; meshes marked
//!    [`AnimeHairPart`] additionally write stencil value `1` after passing the
//!    depth test. Non-hair occluders are binned before hair bins, so a closer
//!    hand/prop wins depth first and prevents the bangs behind it from writing
//!    stencil `1`.
//! 2. **Overlay stage** (main `ViewTarget` color + same depth-stencil loaded).
//!    Draws [`AnimeEyebrowOverlay`] meshes with `StencilCompare = Equal(1)`,
//!    `StencilReference = 1`, depth compare `Always`, back-face culling
//!    (`Face::Back`) and alpha blending.
//!
//! Stencil format selection uses [`StencilSupport`] in the frozen order
//! `Depth32FloatStencil8` -> `Depth24PlusStencil8` -> `Disabled`. When disabled
//! the pass is skipped and emits the stable diagnostic
//! [`ANIME_STENCIL_UNSUPPORTED_DIAGNOSTIC`] once per camera without panicking.
//!
//! Entities taking part in stencil writes/tests receive `NoAutomaticBatching`
//! and are queued as unbatchable meshes, so automatic batching cannot merge
//! draws with different stencil pipeline state or clobber
//! `set_stencil_reference`.

use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    ops::Range,
};

use bevy::{
    asset::{AssetId, UntypedAssetId},
    camera::visibility::ViewVisibility,
    core_pipeline::{Core3d, Core3dSystems},
    ecs::system::{SystemParamItem, lifetimeless::SRes},
    log::{error, warn},
    mesh::Mesh3d,
    pbr::{
        DrawMesh, MeshPipeline, MeshPipelineKey, MeshPipelineSystems, RenderMeshInstances,
        SetMeshBindGroup, SetMeshViewBindGroup, SetMeshViewBindingArrayBindGroup, ViewKeyCache,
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
            CachedRenderPipelinePhaseItem, DrawFunctionId, DrawFunctions, PhaseItem,
            PhaseItemBatchSetKey, PhaseItemExtraIndex, RenderCommand, RenderCommandResult,
            SetItemPipeline, TrackedRenderPass, ViewBinnedRenderPhases,
        },
        render_resource::{
            BindGroup, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
            BindGroupLayoutEntry, BindingType, BlendState, Buffer, BufferBindingType,
            BufferInitDescriptor, BufferUsages, CachedRenderPipelineId, ColorWrites,
            CompareFunction, DepthStencilState, Extent3d, Face, LoadOp, Operations, PipelineCache,
            RenderPassDepthStencilAttachment, RenderPassDescriptor, RenderPipelineDescriptor,
            SamplerBindingType, SamplerDescriptor, ShaderStages, SpecializedMeshPipeline,
            SpecializedMeshPipelineError, SpecializedMeshPipelines, StencilFaceState,
            StencilOperation, StencilState, StoreOp, Texture, TextureDescriptor, TextureDimension,
            TextureFormat, TextureSampleType, TextureUsages, TextureView, TextureViewDimension,
        },
        renderer::{RenderContext, RenderDevice, ViewQuery},
        sync_world::{MainEntity, MainEntityHashSet},
        texture::GpuImage,
        view::{
            ExtractedView, NoIndirectDrawing, RenderVisibleEntities, RetainedViewEntity, ViewTarget,
        },
    },
    shader::Shader,
};

use crate::components::{AnimeEyebrowOverlay, AnimeEyebrowOverlaySettings, AnimeHairPart};

use crate::{AnimeCharacterMaterial, AnimeQualityPreset, AnimeRenderSet};

use super::stencil::StencilSupport;

/// Logical embedded path of the eyebrow overlay shader.
pub const ANIME_EYEBROW_SHADER_PATH: &str = "embedded://bevy_hoyo_npr/shaders/eyebrow_overlay.wesl";

/// Stable diagnostic emitted once per camera when no depth-stencil format is
/// available.
pub const ANIME_STENCIL_UNSUPPORTED_DIAGNOSTIC: &str = "ANIME_STENCIL_UNSUPPORTED";

/// Stencil reference/value written by `AnimeHairPart` and tested by
/// `AnimeEyebrowOverlay`.
pub const EYEBROW_OVERLAY_STENCIL_REFERENCE: u32 = 1;

/// Linear RGBA overlay color returned by `eyebrow_overlay.wesl` when the
/// entity has no bound `AnimeCharacterMaterial` base-color texture. Kept in
/// sync with the WESL `EYEBROW_OVERLAY_COLOR` constant.
pub const ANIME_EYEBROW_OVERLAY_DEBUG_COLOR: [f32; 4] = [0.0, 0.85, 1.0, 0.9];

/// Alpha cutoff applied to the sampled `base_color` texture of textured
/// eyebrow overlays (`tex.a < cutoff` discards the fragment).
pub const ANIME_EYEBROW_OVERLAY_ALPHA_CUTOFF: f32 = 0.05;

/// Bind group index used by the lightweight eyebrow overlay material bind
/// group (texture + sampler + uniform), independent of bindless/non-bindless.
const EYEBROW_OVERLAY_BIND_GROUP_INDEX: usize = 3;

/// Reverse-Z clear value matching Bevy's `Camera3d` depth convention. Bevy's
/// 3D pipelines compare depth with `GreaterEqual` and clear to `0.0` (far);
/// the same projection is reused by the eyebrow sub-stages so both depth
/// comparisons stay consistent.
pub const EYEBROW_OVERLAY_DEPTH_CLEAR: f32 = 0.0;

/// Stencil clear value for the mask stage.
pub const EYEBROW_OVERLAY_STENCIL_CLEAR: u32 = 0;

/// Pure selection filter for overlay geometry: visible + marked.
pub fn eyebrow_overlay_entity_selected(visible: bool, has_overlay: bool) -> bool {
    visible && has_overlay
}

/// Pure selection filter for mask-stage occluders: every visible mesh that is
/// not itself an overlay mesh. `AnimeHairPart` meshes write stencil `1`.
pub fn eyebrow_mask_entity_selected(visible: bool, has_overlay: bool) -> bool {
    visible && !has_overlay
}

/// Whether an entity participates in stencil writes/tests and therefore must
/// opt out of automatic batching.
pub fn eyebrow_entity_needs_no_automatic_batching(has_overlay: bool, has_hair_part: bool) -> bool {
    has_overlay || has_hair_part
}

/// Pure resolution/format check for the independent depth-stencil target.
///
/// Returns `true` when a texture must be (re)created because the camera
/// resolution or selected depth-stencil format changed. Returns `false` when
/// stencil is disabled (no texture is created).
pub fn eyebrow_overlay_target_requires_rebuild(
    previous_size: Option<UVec2>,
    previous_format: Option<TextureFormat>,
    desired_size: UVec2,
    desired_support: StencilSupport,
) -> bool {
    let Some(desired_format) = desired_support.texture_format() else {
        return false;
    };
    previous_size != Some(desired_size) || previous_format != Some(desired_format)
}

/// Returns the stable diagnostic code when stencil is unavailable.
pub fn eyebrow_overlay_stencil_diagnostic(support: StencilSupport) -> Option<&'static str> {
    match support {
        StencilSupport::Disabled => Some(ANIME_STENCIL_UNSUPPORTED_DIAGNOSTIC),
        StencilSupport::Depth32FloatStencil8 | StencilSupport::Depth24PlusStencil8 => None,
    }
}

/// Returns the `ANIME_STENCIL_UNSUPPORTED` diagnostic at most once per camera
/// key while stencil support is [`StencilSupport::Disabled`].
pub fn eyebrow_overlay_stencil_warning_once<K: Eq + Hash>(
    support: StencilSupport,
    warned_cameras: &mut HashSet<K>,
    camera: K,
) -> Option<&'static str> {
    let code = eyebrow_overlay_stencil_diagnostic(support)?;
    warned_cameras.insert(camera).then_some(code)
}

/// Adds `NoAutomaticBatching` to eyebrow/hair entities so Bevy's automatic
/// batching cannot merge draws participating in stencil state changes.
#[allow(clippy::type_complexity)]
fn ensure_eyebrow_no_automatic_batching(
    mut commands: Commands,
    entities: Query<
        Entity,
        (
            Or<(With<AnimeEyebrowOverlay>, With<AnimeHairPart>)>,
            Without<NoAutomaticBatching>,
        ),
    >,
) {
    for entity in &entities {
        commands.entity(entity).try_insert(NoAutomaticBatching);
    }
}

/// Standalone plugin mounting `EyebrowOverlayPass`.
///
/// Safe under `MinimalPlugins`: without an `AssetServer`/`RenderApp` it only
/// registers component types and the `NoAutomaticBatching` marker system.
#[derive(Default)]
pub struct EyebrowOverlayPlugin;

impl Plugin for EyebrowOverlayPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<AnimeEyebrowOverlay>()
            .register_type::<AnimeEyebrowOverlaySettings>()
            .register_type::<AnimeHairPart>()
            .add_systems(PostUpdate, ensure_eyebrow_no_automatic_batching);

        if !app.world().contains_resource::<AssetServer>() {
            return;
        }
        crate::register_embedded_shaders(app);

        if app.get_sub_app_mut(RenderApp).is_none() {
            return;
        }
        app.add_plugins(
            BinnedRenderPhasePlugin::<EyebrowMaskPhase, MeshPipeline>::new(
                RenderDebugFlags::default(),
            ),
        );
        app.add_plugins(
            BinnedRenderPhasePlugin::<EyebrowOverlayPhase, MeshPipeline>::new(
                RenderDebugFlags::default(),
            ),
        );

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_resource::<DrawFunctions<EyebrowMaskPhase>>()
            .add_render_command::<EyebrowMaskPhase, DrawEyebrowMask>()
            .init_resource::<DrawFunctions<EyebrowOverlayPhase>>()
            .add_render_command::<EyebrowOverlayPhase, DrawEyebrowOverlay>()
            .init_gpu_resource::<RenderEyebrowMaskEntities>()
            .init_gpu_resource::<RenderEyebrowOverlayEntities>()
            .init_gpu_resource::<QueuedEyebrowMaskEntities>()
            .init_gpu_resource::<QueuedEyebrowOverlayEntities>()
            .init_gpu_resource::<EyebrowOverlayStencilSupport>()
            .init_gpu_resource::<EyebrowOverlayTargets>()
            .init_gpu_resource::<EyebrowOverlayWarnedCameras>()
            .init_gpu_resource::<EyebrowOverlayBindGroupLayout>()
            .init_gpu_resource::<EyebrowOverlayBindGroupResources>()
            .init_gpu_resource::<EyebrowOverlayBindGroups>()
            .init_gpu_resource::<SpecializedMeshPipelines<EyebrowOverlayPipeline>>()
            .add_systems(
                RenderStartup,
                init_eyebrow_overlay_pipeline.after(MeshPipelineSystems),
            )
            .add_systems(
                Render,
                (
                    prepare_eyebrow_overlay_targets.in_set(RenderSystems::PrepareResources),
                    prepare_eyebrow_overlay_bind_groups.in_set(RenderSystems::PrepareResources),
                ),
            )
            .add_systems(
                ExtractSchedule,
                (
                    extract_eyebrow_overlay_entities,
                    extract_eyebrow_overlay_phases,
                ),
            )
            .add_systems(
                Render,
                (queue_eyebrow_mask_meshes, queue_eyebrow_overlay_meshes)
                    .in_set(RenderSystems::QueueMeshes),
            );

        if render_app.get_schedule(Core3d).is_none() {
            return;
        }

        render_app.configure_sets(
            Core3d,
            AnimeRenderSet::EyebrowOverlay
                .after(AnimeRenderSet::Outline)
                .after(Core3dSystems::MainPass)
                .before(AnimeRenderSet::ShadowFeatures)
                .before(Core3dSystems::PostProcess),
        );
        render_app.add_systems(
            Core3d,
            eyebrow_overlay_pass.in_set(AnimeRenderSet::EyebrowOverlay),
        );
    }
}

/// Extracted metadata for a mask-stage mesh.
#[derive(Clone, Copy, Debug, Default)]
struct EyebrowMaskInfo {
    writes_stencil: bool,
}

/// Extracted metadata for an overlay-stage mesh.
#[derive(Clone, Debug, PartialEq)]
struct EyebrowOverlayInfo {
    material_id: Option<AssetId<AnimeCharacterMaterial>>,
    base_color_id: Option<AssetId<Image>>,
    opacity: f32,
    double_sided: bool,
}

impl Default for EyebrowOverlayInfo {
    fn default() -> Self {
        Self {
            material_id: None,
            base_color_id: None,
            opacity: AnimeEyebrowOverlaySettings::default().opacity,
            double_sided: false,
        }
    }
}

/// Render-world resource holding visible mask-stage entities.
#[derive(Resource, Default, Deref, DerefMut)]
struct RenderEyebrowMaskEntities(HashMap<MainEntity, EyebrowMaskInfo>);

/// Render-world resource holding visible overlay entities.
#[derive(Resource, Default, Deref, DerefMut)]
struct RenderEyebrowOverlayEntities(HashMap<MainEntity, EyebrowOverlayInfo>);

/// Complete cached mask queued state; any field change re-bins the entity.
#[derive(Clone, Debug, PartialEq, Eq)]
struct EyebrowMaskQueuedState {
    writes_stencil: bool,
    pipeline: CachedRenderPipelineId,
    layout: MeshVertexBufferLayoutRef,
    asset_id: UntypedAssetId,
    slabs: MeshSlabs,
}

/// Complete cached overlay queued state; any field change re-bins the entity.
#[derive(Clone, Debug, PartialEq, Eq)]
struct EyebrowOverlayQueuedState {
    pipeline: CachedRenderPipelineId,
    layout: MeshVertexBufferLayoutRef,
    asset_id: UntypedAssetId,
    slabs: MeshSlabs,
    material_id: Option<UntypedAssetId>,
    base_color_id: Option<AssetId<Image>>,
    double_sided: bool,
    opacity_bits: u32,
}

/// Tracks which main entities are currently binned per view for the mask phase
/// together with their full queued state.
#[derive(Resource, Default, Deref, DerefMut)]
struct QueuedEyebrowMaskEntities(
    HashMap<RetainedViewEntity, HashMap<MainEntity, EyebrowMaskQueuedState>>,
);

/// Tracks which main entities are currently binned per view for the overlay
/// phase together with their full queued state.
#[derive(Resource, Default, Deref, DerefMut)]
struct QueuedEyebrowOverlayEntities(
    HashMap<RetainedViewEntity, HashMap<MainEntity, EyebrowOverlayQueuedState>>,
);

/// GPU bind group layout for the lightweight eyebrow overlay material group.
#[derive(Resource, Default)]
struct EyebrowOverlayBindGroupLayout {
    layout: Option<BindGroupLayout>,
}

/// Fallback 1x1 white texture/sampler used when an overlay entity has no
/// `AnimeCharacterMaterial` base-color texture (debug-color fallback branch).
#[derive(Resource, Default)]
struct EyebrowOverlayBindGroupResources {
    _fallback_texture: Option<Texture>,
    fallback_view: Option<TextureView>,
    fallback_sampler: Option<bevy::render::render_resource::Sampler>,
}

/// Per-frame overlay uniform buffers + bind groups keyed by main entity.
#[derive(Resource, Default)]
struct EyebrowOverlayBindGroups {
    entries: HashMap<MainEntity, (Buffer, BindGroup)>,
}

/// Render resource carrying the probed depth-stencil capability.
#[derive(Resource, Clone, Copy, Debug)]
struct EyebrowOverlayStencilSupport(StencilSupport);

impl Default for EyebrowOverlayStencilSupport {
    fn default() -> Self {
        Self(StencilSupport::Disabled)
    }
}

/// Per-camera independent depth-stencil target.
struct EyebrowOverlayTarget {
    size: UVec2,
    format: TextureFormat,
    #[allow(dead_code)]
    texture: Texture,
    view: TextureView,
}

/// Camera-resolution independent depth-stencil targets keyed by view.
#[derive(Resource, Default, Deref, DerefMut)]
struct EyebrowOverlayTargets(HashMap<RetainedViewEntity, EyebrowOverlayTarget>);

/// Tracks cameras that already emitted `ANIME_STENCIL_UNSUPPORTED`.
#[derive(Resource, Default, Deref, DerefMut)]
struct EyebrowOverlayWarnedCameras(HashSet<RetainedViewEntity>);

/// Render resource wrapping the reused [`MeshPipeline`] and eyebrow shader.
#[derive(Resource, Clone)]
struct EyebrowOverlayPipeline {
    mesh_pipeline: MeshPipeline,
    shader: Handle<Shader>,
    overlay_layout: BindGroupLayoutDescriptor,
}

fn eyebrow_overlay_bind_group_layout_entries() -> &'static [BindGroupLayoutEntry] {
    const ENTRIES: [BindGroupLayoutEntry; 3] = [
        BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 2,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
    ];
    &ENTRIES
}

fn eyebrow_overlay_bind_group_layout_descriptor() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "eyebrow_overlay_material_layout",
        eyebrow_overlay_bind_group_layout_entries(),
    )
}

/// Pipeline role within the eyebrow overlay pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum EyebrowPipelineKind {
    /// Depth-only non-hair occluder (no stencil write).
    Occluder,
    /// Depth + stencil write `1` for `AnimeHairPart`.
    Hair,
    /// Alpha-blended color overlay, stencil `Equal(1)`, depth `Always`,
    /// back-face culling.
    Overlay,
}

/// Specialization key: inherited [`MeshPipelineKey`] plus pass role and
/// selected depth-stencil format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct EyebrowOverlayKey {
    mesh_key: MeshPipelineKey,
    kind: EyebrowPipelineKind,
    stencil_support: StencilSupport,
    double_sided: bool,
}

impl SpecializedMeshPipeline for EyebrowOverlayPipeline {
    type Key = EyebrowOverlayKey;

    fn specialize(
        &self,
        key: Self::Key,
        layout: &MeshVertexBufferLayoutRef,
    ) -> Result<RenderPipelineDescriptor, SpecializedMeshPipelineError> {
        let mut descriptor = self.mesh_pipeline.specialize(key.mesh_key, layout)?;
        let format = key
            .stencil_support
            .texture_format()
            .unwrap_or(TextureFormat::Depth32FloatStencil8);

        descriptor.label = Some(
            match key.kind {
                EyebrowPipelineKind::Occluder => "eyebrow_overlay_occluder_pipeline",
                EyebrowPipelineKind::Hair => "eyebrow_overlay_hair_stencil_pipeline",
                EyebrowPipelineKind::Overlay => "eyebrow_overlay_color_pipeline",
            }
            .into(),
        );
        descriptor.vertex.shader = self.shader.clone();
        descriptor.vertex.entry_point = Some("vertex".into());

        match key.kind {
            EyebrowPipelineKind::Occluder | EyebrowPipelineKind::Hair => {
                descriptor.fragment = None;
                // Depth/stencil mask geometry is double-sided so occluders
                // block bangs regardless of winding; only the overlay stage is
                // forced front-facing.
                descriptor.primitive.cull_mode = None;
            }
            EyebrowPipelineKind::Overlay => {
                if let Some(fragment) = descriptor.fragment.as_mut() {
                    fragment.shader = self.shader.clone();
                    fragment.entry_point = Some("fragment".into());
                    for target in &mut fragment.targets {
                        if let Some(target) = target.as_mut() {
                            target.blend = Some(BlendState::ALPHA_BLENDING);
                            target.write_mask = ColorWrites::ALL;
                        }
                    }
                }
                descriptor.set_layout(
                    EYEBROW_OVERLAY_BIND_GROUP_INDEX,
                    self.overlay_layout.clone(),
                );
                // Single-sided by default so back-facing eyebrow meshes are
                // culled when the camera orbits behind the character;
                // double-sided materials/settings render both faces.
                descriptor.primitive.cull_mode = if key.double_sided {
                    None
                } else {
                    Some(Face::Back)
                };
            }
        }

        if let Some(depth_stencil) = descriptor.depth_stencil.as_mut() {
            *depth_stencil = DepthStencilState {
                format,
                depth_write_enabled: Some(matches!(
                    key.kind,
                    EyebrowPipelineKind::Occluder | EyebrowPipelineKind::Hair
                )),
                depth_compare: Some(match key.kind {
                    EyebrowPipelineKind::Overlay => CompareFunction::Always,
                    EyebrowPipelineKind::Occluder | EyebrowPipelineKind::Hair => {
                        CompareFunction::GreaterEqual
                    }
                }),
                stencil: match key.kind {
                    EyebrowPipelineKind::Occluder => StencilState {
                        front: StencilFaceState::IGNORE,
                        back: StencilFaceState::IGNORE,
                        read_mask: 0,
                        write_mask: 0,
                    },
                    EyebrowPipelineKind::Hair => {
                        let face = StencilFaceState {
                            compare: CompareFunction::Always,
                            fail_op: StencilOperation::Keep,
                            depth_fail_op: StencilOperation::Keep,
                            pass_op: StencilOperation::Replace,
                        };
                        StencilState {
                            front: face,
                            back: face,
                            read_mask: 0xFF,
                            write_mask: 0xFF,
                        }
                    }
                    EyebrowPipelineKind::Overlay => {
                        let face = StencilFaceState {
                            compare: CompareFunction::Equal,
                            fail_op: StencilOperation::Keep,
                            depth_fail_op: StencilOperation::Keep,
                            pass_op: StencilOperation::Keep,
                        };
                        StencilState {
                            front: face,
                            back: face,
                            read_mask: 0xFF,
                            write_mask: 0,
                        }
                    }
                },
                bias: Default::default(),
            };
        }

        Ok(descriptor)
    }
}

/// Batch-set key shared by the mask and overlay phases.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EyebrowOverlayBatchSetKey {
    /// Specialized pipeline.
    pub pipeline: CachedRenderPipelineId,
    /// Draw function id.
    pub draw_function: DrawFunctionId,
    /// Mesh allocation slabs of the instance.
    pub slabs: MeshSlabs,
}

impl PhaseItemBatchSetKey for EyebrowOverlayBatchSetKey {
    fn indexed(&self) -> bool {
        self.slabs.index_slab_id.is_some()
    }
}

/// Bin key for the mask phase. `kind` sorts occluders (`0`) before hair (`1`)
/// so closer non-hair occluders write depth and block bangs from writing
/// stencil `1`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EyebrowMaskBinKey {
    /// `0` = occluder, `1` = hair stencil writer.
    pub kind: u8,
    /// Mesh asset id.
    pub asset_id: UntypedAssetId,
}

/// Bin key for the overlay phase.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EyebrowOverlayBinKey {
    /// Mesh asset id.
    pub asset_id: UntypedAssetId,
}

/// Custom binned render phase item for mask-stage meshes.
pub struct EyebrowMaskPhase {
    pub batch_set_key: EyebrowOverlayBatchSetKey,
    pub bin_key: EyebrowMaskBinKey,
    pub representative_entity: (Entity, MainEntity),
    pub batch_range: Range<u32>,
    pub extra_index: PhaseItemExtraIndex,
}

/// Custom binned render phase item for overlay meshes.
pub struct EyebrowOverlayPhase {
    pub batch_set_key: EyebrowOverlayBatchSetKey,
    pub bin_key: EyebrowOverlayBinKey,
    pub representative_entity: (Entity, MainEntity),
    pub batch_range: Range<u32>,
    pub extra_index: PhaseItemExtraIndex,
}

macro_rules! impl_eyebrow_phase_item {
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
            type BatchSetKey = EyebrowOverlayBatchSetKey;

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

impl_eyebrow_phase_item!(EyebrowMaskPhase, EyebrowMaskBinKey);
impl_eyebrow_phase_item!(EyebrowOverlayPhase, EyebrowOverlayBinKey);

/// Draw command chain reusing standard mesh view + mesh/skinning/morph bind
/// groups and indirect draw commands.
type DrawEyebrowMask = (
    SetItemPipeline,
    SetMeshViewBindGroup<0>,
    SetMeshViewBindingArrayBindGroup<1>,
    SetMeshBindGroup<2>,
    DrawMesh,
);

type DrawEyebrowOverlay = (
    SetItemPipeline,
    SetMeshViewBindGroup<0>,
    SetMeshViewBindingArrayBindGroup<1>,
    SetMeshBindGroup<2>,
    SetEyebrowOverlayBindGroup,
    DrawMesh,
);

/// Binds the per-entity lightweight overlay material group (texture, sampler,
/// uniform) at group 3.
struct SetEyebrowOverlayBindGroup;

impl RenderCommand<EyebrowOverlayPhase> for SetEyebrowOverlayBindGroup {
    type Param = SRes<EyebrowOverlayBindGroups>;
    type ViewQuery = ();
    type ItemQuery = ();

    #[inline]
    fn render<'w>(
        item: &EyebrowOverlayPhase,
        _view: (),
        _item_query: Option<()>,
        bind_groups: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let bind_groups = bind_groups.into_inner();
        let Some((_, bind_group)) = bind_groups.entries.get(&item.representative_entity.1) else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(EYEBROW_OVERLAY_BIND_GROUP_INDEX, bind_group, &[]);
        RenderCommandResult::Success
    }
}

fn init_eyebrow_overlay_pipeline(
    mut commands: Commands,
    mesh_pipeline: Res<MeshPipeline>,
    render_device: Res<RenderDevice>,
    asset_server: Res<AssetServer>,
    mut support: ResMut<EyebrowOverlayStencilSupport>,
    mut layout_res: ResMut<EyebrowOverlayBindGroupLayout>,
    mut resources: ResMut<EyebrowOverlayBindGroupResources>,
) {
    support.0 = StencilSupport::probe_render_device(&render_device);
    let shader = asset_server.load(ANIME_EYEBROW_SHADER_PATH);
    let overlay_layout = eyebrow_overlay_bind_group_layout_descriptor();
    let layout = render_device
        .create_bind_group_layout(overlay_layout.label.as_ref(), &overlay_layout.entries);
    layout_res.layout = Some(layout);
    let fallback_texture = render_device.create_texture(&TextureDescriptor {
        label: Some("eyebrow_overlay_fallback_texture"),
        size: Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8UnormSrgb,
        usage: TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let fallback_view = fallback_texture.create_view(&Default::default());
    let fallback_sampler = render_device.create_sampler(&SamplerDescriptor::default());
    resources._fallback_texture = Some(fallback_texture);
    resources.fallback_view = Some(fallback_view);
    resources.fallback_sampler = Some(fallback_sampler);
    commands.insert_resource(EyebrowOverlayPipeline {
        mesh_pipeline: mesh_pipeline.clone(),
        shader,
        overlay_layout,
    });
}

#[allow(clippy::too_many_arguments)]
fn prepare_eyebrow_overlay_bind_groups(
    render_device: Res<RenderDevice>,
    overlay_entities: Res<RenderEyebrowOverlayEntities>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    layout: Res<EyebrowOverlayBindGroupLayout>,
    resources: Res<EyebrowOverlayBindGroupResources>,
    mut bind_groups: ResMut<EyebrowOverlayBindGroups>,
) {
    bind_groups.entries.clear();
    let Some(layout) = layout.layout.as_ref() else {
        return;
    };
    let (Some(fallback_view), Some(fallback_sampler)) = (
        resources.fallback_view.as_ref(),
        resources.fallback_sampler.as_ref(),
    ) else {
        return;
    };

    for (&main_entity, info) in overlay_entities.iter() {
        let texture_source = info
            .base_color_id
            .and_then(|id| gpu_images.get(id))
            .map(|image| (&image.texture_view, &image.sampler));
        let (texture_view, sampler, has_texture) = match texture_source {
            Some((view, sampler)) => (view, sampler, 1.0_f32),
            None => (fallback_view, fallback_sampler, 0.0_f32),
        };
        let opacity = if info.opacity.is_finite() {
            info.opacity.clamp(0.0, 1.0)
        } else {
            AnimeEyebrowOverlaySettings::default().opacity
        };
        let params = [
            has_texture,
            opacity,
            ANIME_EYEBROW_OVERLAY_ALPHA_CUTOFF,
            0.0_f32,
        ];
        let mut bytes = Vec::with_capacity(16);
        for value in params {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let buffer = render_device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("eyebrow_overlay_uniform"),
            contents: &bytes,
            usage: BufferUsages::UNIFORM,
        });
        let bind_group = render_device.create_bind_group(
            "eyebrow_overlay_material_bind_group",
            layout,
            &[
                BindGroupEntry {
                    binding: 0,
                    resource: bevy::render::render_resource::BindingResource::TextureView(
                        texture_view,
                    ),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: bevy::render::render_resource::BindingResource::Sampler(sampler),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: buffer.as_entire_binding(),
                },
            ],
        );
        bind_groups
            .entries
            .insert(main_entity, (buffer, bind_group));
    }
}

#[allow(clippy::type_complexity)]
fn extract_eyebrow_overlay_entities(
    mut mask_entities: ResMut<RenderEyebrowMaskEntities>,
    mut overlay_entities: ResMut<RenderEyebrowOverlayEntities>,
    materials: Option<Extract<Res<Assets<AnimeCharacterMaterial>>>>,
    query: Extract<
        Query<
            (
                Entity,
                &ViewVisibility,
                Has<AnimeHairPart>,
                Has<AnimeEyebrowOverlay>,
                Option<&MeshMaterial3d<AnimeCharacterMaterial>>,
                Option<&AnimeEyebrowOverlaySettings>,
            ),
            With<Mesh3d>,
        >,
    >,
) {
    mask_entities.clear();
    overlay_entities.clear();
    let material_assets: Option<&Assets<AnimeCharacterMaterial>> =
        materials.as_deref().map(|assets| &**assets);
    for (entity, visibility, has_hair, has_overlay, character_material, settings) in &query {
        let visible = visibility.get();
        let main_entity = MainEntity::from(entity);
        if eyebrow_overlay_entity_selected(visible, has_overlay) {
            let material_asset = character_material
                .and_then(|handle| material_assets.and_then(|assets| assets.get(&handle.0)));
            let material_id = character_material.map(|handle| handle.0.id());
            let base_color_id = material_asset.map(|material| material.base_color.id());
            let inherited_double_sided =
                material_asset.is_some_and(|material| material.double_sided);
            let settings = settings.copied().unwrap_or_default();
            overlay_entities.insert(
                main_entity,
                EyebrowOverlayInfo {
                    material_id,
                    base_color_id,
                    opacity: settings.opacity,
                    double_sided: settings.double_sided || inherited_double_sided,
                },
            );
        } else if eyebrow_mask_entity_selected(visible, has_overlay) {
            mask_entities.insert(
                main_entity,
                EyebrowMaskInfo {
                    writes_stencil: has_hair,
                },
            );
        }
    }
}

#[allow(clippy::type_complexity)]
fn extract_eyebrow_overlay_phases(
    mut mask_phases: ResMut<ViewBinnedRenderPhases<EyebrowMaskPhase>>,
    mut overlay_phases: ResMut<ViewBinnedRenderPhases<EyebrowOverlayPhase>>,
    mut queued_mask: ResMut<QueuedEyebrowMaskEntities>,
    mut queued_overlay: ResMut<QueuedEyebrowOverlayEntities>,
    global_quality: Option<Extract<Res<AnimeQualityPreset>>>,
    cameras: Extract<
        Query<
            (
                Entity,
                &Camera,
                Has<NoIndirectDrawing>,
                Option<&AnimeQualityPreset>,
            ),
            With<Camera3d>,
        >,
    >,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
) {
    let fallback_quality = global_quality
        .as_deref()
        .map(|quality| **quality)
        .unwrap_or_default();
    let mut live_views = MainEntityHashSet::default();
    for (main_entity, camera, no_indirect_drawing, camera_quality) in &cameras {
        if !camera.is_active {
            continue;
        }
        // The quality grade gates the whole pass (`PcHigh` only); an inactive
        // view is left out of `live_views` so stale bins/targets are retained
        // away below.
        let quality = camera_quality.copied().unwrap_or(fallback_quality);
        if !quality.supports_eyebrow_overlay() {
            continue;
        }
        let gpu_preprocessing_mode = gpu_preprocessing_support.min(if no_indirect_drawing {
            GpuPreprocessingMode::PreprocessingOnly
        } else {
            GpuPreprocessingMode::Culling
        });
        let retained_view_entity = RetainedViewEntity::new(main_entity.into(), None, 0);
        mask_phases.prepare_for_new_frame(retained_view_entity, gpu_preprocessing_mode);
        overlay_phases.prepare_for_new_frame(retained_view_entity, gpu_preprocessing_mode);
        live_views.insert(MainEntity::from(main_entity));
    }

    queued_mask.retain(|view, _| live_views.contains(&view.main_entity));
    queued_overlay.retain(|view, _| live_views.contains(&view.main_entity));
    mask_phases.retain(|view, _| live_views.contains(&view.main_entity));
    overlay_phases.retain(|view, _| live_views.contains(&view.main_entity));
}

#[allow(clippy::too_many_arguments)]
fn prepare_eyebrow_overlay_targets(
    render_device: Res<RenderDevice>,
    support: Res<EyebrowOverlayStencilSupport>,
    mut targets: ResMut<EyebrowOverlayTargets>,
    mut warned_cameras: ResMut<EyebrowOverlayWarnedCameras>,
    views: Query<(&ExtractedView, &ExtractedCamera)>,
) {
    let mut live_views = HashSet::new();
    for (view, _camera) in &views {
        let retained_view = view.retained_view_entity;
        live_views.insert(retained_view);

        if let Some(code) =
            eyebrow_overlay_stencil_warning_once(support.0, &mut warned_cameras.0, retained_view)
        {
            warn!(
                "{code}: no supported depth-stencil format (Depth32FloatStencil8 / Depth24PlusStencil8); skipping EyebrowOverlayPass for camera {:?}",
                view.retained_view_entity
            );
            targets.0.remove(&retained_view);
            continue;
        }

        let Some(format) = support.0.texture_format() else {
            targets.0.remove(&retained_view);
            continue;
        };
        let size = UVec2::new(view.viewport.z.max(1), view.viewport.w.max(1));
        let previous = targets.0.get(&retained_view);
        if !eyebrow_overlay_target_requires_rebuild(
            previous.map(|target| target.size),
            previous.map(|target| target.format),
            size,
            support.0,
        ) {
            continue;
        }

        let texture = render_device.create_texture(&TextureDescriptor {
            label: Some("eyebrow_overlay_depth_stencil_texture"),
            size: Extent3d {
                width: size.x,
                height: size.y,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view_tex = texture.create_view(&Default::default());
        targets.0.insert(
            retained_view,
            EyebrowOverlayTarget {
                size,
                format,
                texture,
                view: view_tex,
            },
        );
    }

    targets.0.retain(|view, _| live_views.contains(view));
    warned_cameras.0.retain(|view| live_views.contains(view));
}

#[allow(clippy::too_many_arguments)]
fn queue_eyebrow_mask_meshes(
    mask_entities: Res<RenderEyebrowMaskEntities>,
    render_mesh_instances: Res<RenderMeshInstances>,
    render_meshes: Res<RenderAssets<RenderMesh>>,
    mesh_allocator: Res<MeshAllocator>,
    view_key_cache: Res<ViewKeyCache>,
    eyebrow_pipeline: Res<EyebrowOverlayPipeline>,
    support: Res<EyebrowOverlayStencilSupport>,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedMeshPipelines<EyebrowOverlayPipeline>>,
    draw_functions: Res<DrawFunctions<EyebrowMaskPhase>>,
    mut mask_phases: ResMut<ViewBinnedRenderPhases<EyebrowMaskPhase>>,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut queued_entities: ResMut<QueuedEyebrowMaskEntities>,
    views: Query<(&ExtractedView, &RenderVisibleEntities)>,
) {
    if support.0.texture_format().is_none() {
        return;
    }
    let draw_function = draw_functions.read().id::<DrawEyebrowMask>();

    for (view, visible_entities) in &views {
        let Some(phase) = mask_phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let Some(view_key) = view_key_cache.get(&view.retained_view_entity) else {
            continue;
        };
        let Some(mesh_class) = visible_entities.get::<Mesh3d>() else {
            continue;
        };

        let visible_mask_entities: Vec<(Entity, MainEntity, EyebrowMaskInfo)> = mesh_class
            .entities_cpu_culling
            .iter()
            .copied()
            .chain(
                mesh_class
                    .entities_gpu_culling
                    .iter()
                    .map(|(&main_entity, &render_entity)| (render_entity, main_entity)),
            )
            .filter_map(|(render_entity, main_entity)| {
                mask_entities
                    .get(&main_entity)
                    .copied()
                    .map(|info| (render_entity, main_entity, info))
            })
            .collect();

        let previous = queued_entities
            .entry(view.retained_view_entity)
            .or_default();
        let previous_snapshot: Vec<(MainEntity, EyebrowMaskQueuedState)> = previous
            .iter()
            .map(|(&entity, state)| (entity, state.clone()))
            .collect();
        for (main_entity, previous_state) in previous_snapshot {
            let current_info = visible_mask_entities
                .iter()
                .find(|&&(_, visible, _)| visible == main_entity)
                .map(|&(_, _, info)| info);
            // If the entity vanished or its extracted metadata changed
            // (`writes_stencil`), re-specialize and compare below.
            if let Some(info) = current_info
                && info.writes_stencil == previous_state.writes_stencil
            {
                continue;
            }
            phase.remove(main_entity);
            previous.remove(&main_entity);
        }

        for (render_entity, main_entity, info) in visible_mask_entities {
            let Some(mesh_instance) = render_mesh_instances.render_mesh_queue_data(main_entity)
            else {
                continue;
            };
            let Some(mesh) = render_meshes.get(mesh_instance.mesh_asset_id()) else {
                continue;
            };
            let Some(slabs) = mesh_allocator.mesh_slabs(&mesh_instance.mesh_asset_id()) else {
                continue;
            };

            let mesh_key = *view_key | MeshPipelineKey::from_bits_retain(mesh.key_bits.bits());
            let kind = if info.writes_stencil {
                EyebrowPipelineKind::Hair
            } else {
                EyebrowPipelineKind::Occluder
            };
            let pipeline_key = EyebrowOverlayKey {
                mesh_key,
                kind,
                stencil_support: support.0,
                double_sided: false,
            };

            let pipeline_id = match pipelines.specialize(
                &pipeline_cache,
                &eyebrow_pipeline,
                pipeline_key,
                &mesh.layout,
            ) {
                Ok(pipeline_id) => pipeline_id,
                Err(err) => {
                    error!("eyebrow overlay mask pipeline specialization failed: {err}");
                    continue;
                }
            };
            let new_state = EyebrowMaskQueuedState {
                writes_stencil: info.writes_stencil,
                pipeline: pipeline_id,
                layout: mesh.layout.clone(),
                asset_id: mesh_instance.mesh_asset_id().untyped(),
                slabs,
            };
            if previous.get(&main_entity) == Some(&new_state) {
                continue;
            }
            if previous.contains_key(&main_entity) {
                phase.remove(main_entity);
            }

            phase.add(
                EyebrowOverlayBatchSetKey {
                    pipeline: pipeline_id,
                    draw_function,
                    slabs,
                },
                EyebrowMaskBinKey {
                    kind: if info.writes_stencil { 1 } else { 0 },
                    asset_id: mesh_instance.mesh_asset_id().untyped(),
                },
                (render_entity, main_entity),
                mesh_instance.current_uniform_index,
                // Always unbatchable: stencil reference/state is dynamic pass
                // state and must never be merged across draws.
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
fn queue_eyebrow_overlay_meshes(
    overlay_entities: Res<RenderEyebrowOverlayEntities>,
    render_mesh_instances: Res<RenderMeshInstances>,
    render_meshes: Res<RenderAssets<RenderMesh>>,
    mesh_allocator: Res<MeshAllocator>,
    view_key_cache: Res<ViewKeyCache>,
    eyebrow_pipeline: Res<EyebrowOverlayPipeline>,
    support: Res<EyebrowOverlayStencilSupport>,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedMeshPipelines<EyebrowOverlayPipeline>>,
    draw_functions: Res<DrawFunctions<EyebrowOverlayPhase>>,
    mut overlay_phases: ResMut<ViewBinnedRenderPhases<EyebrowOverlayPhase>>,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut queued_entities: ResMut<QueuedEyebrowOverlayEntities>,
    views: Query<(&ExtractedView, &RenderVisibleEntities)>,
) {
    if support.0.texture_format().is_none() {
        return;
    }
    let draw_function = draw_functions.read().id::<DrawEyebrowOverlay>();

    for (view, visible_entities) in &views {
        let Some(phase) = overlay_phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let Some(view_key) = view_key_cache.get(&view.retained_view_entity) else {
            continue;
        };
        let Some(mesh_class) = visible_entities.get::<Mesh3d>() else {
            continue;
        };

        let visible_overlay_entities: Vec<(Entity, MainEntity, EyebrowOverlayInfo)> = mesh_class
            .entities_cpu_culling
            .iter()
            .copied()
            .chain(
                mesh_class
                    .entities_gpu_culling
                    .iter()
                    .map(|(&main_entity, &render_entity)| (render_entity, main_entity)),
            )
            .filter_map(|(render_entity, main_entity)| {
                overlay_entities
                    .get(&main_entity)
                    .cloned()
                    .map(|info| (render_entity, main_entity, info))
            })
            .collect();

        let previous = queued_entities
            .entry(view.retained_view_entity)
            .or_default();
        let previous_snapshot: Vec<MainEntity> = previous.keys().copied().collect();
        for main_entity in previous_snapshot {
            let unchanged = visible_overlay_entities.iter().any(|(_, visible, info)| {
                *visible == main_entity
                    && previous.get(&main_entity).is_some_and(|state| {
                        state.material_id == info.material_id.map(|id| id.untyped())
                            && state.base_color_id == info.base_color_id
                            && state.double_sided == info.double_sided
                            && state.opacity_bits == info.opacity.to_bits()
                    })
            });
            if !unchanged {
                phase.remove(main_entity);
                previous.remove(&main_entity);
            }
        }

        for (render_entity, main_entity, info) in visible_overlay_entities {
            let Some(mesh_instance) = render_mesh_instances.render_mesh_queue_data(main_entity)
            else {
                continue;
            };
            let Some(mesh) = render_meshes.get(mesh_instance.mesh_asset_id()) else {
                continue;
            };
            let Some(slabs) = mesh_allocator.mesh_slabs(&mesh_instance.mesh_asset_id()) else {
                continue;
            };

            let mesh_key = *view_key | MeshPipelineKey::from_bits_retain(mesh.key_bits.bits());
            let pipeline_key = EyebrowOverlayKey {
                mesh_key,
                kind: EyebrowPipelineKind::Overlay,
                stencil_support: support.0,
                double_sided: info.double_sided,
            };

            let pipeline_id = match pipelines.specialize(
                &pipeline_cache,
                &eyebrow_pipeline,
                pipeline_key,
                &mesh.layout,
            ) {
                Ok(pipeline_id) => pipeline_id,
                Err(err) => {
                    error!("eyebrow overlay color pipeline specialization failed: {err}");
                    continue;
                }
            };
            let new_state = EyebrowOverlayQueuedState {
                pipeline: pipeline_id,
                layout: mesh.layout.clone(),
                asset_id: mesh_instance.mesh_asset_id().untyped(),
                slabs,
                material_id: info.material_id.map(|id| id.untyped()),
                base_color_id: info.base_color_id,
                double_sided: info.double_sided,
                opacity_bits: info.opacity.to_bits(),
            };
            if previous.get(&main_entity) == Some(&new_state) {
                continue;
            }
            if previous.contains_key(&main_entity) {
                phase.remove(main_entity);
            }

            phase.add(
                EyebrowOverlayBatchSetKey {
                    pipeline: pipeline_id,
                    draw_function,
                    slabs,
                },
                EyebrowOverlayBinKey {
                    asset_id: mesh_instance.mesh_asset_id().untyped(),
                },
                (render_entity, main_entity),
                mesh_instance.current_uniform_index,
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
fn eyebrow_overlay_pass(
    world: &World,
    view: ViewQuery<(&ExtractedCamera, &ExtractedView, &ViewTarget)>,
    support: Res<EyebrowOverlayStencilSupport>,
    targets: Res<EyebrowOverlayTargets>,
    mask_phases: Res<ViewBinnedRenderPhases<EyebrowMaskPhase>>,
    overlay_phases: Res<ViewBinnedRenderPhases<EyebrowOverlayPhase>>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();
    let (camera, extracted_view, view_target) = view.into_inner();

    if support.0.texture_format().is_none() {
        return;
    }
    let Some(target) = targets.get(&extracted_view.retained_view_entity) else {
        return;
    };
    let Some(overlay_phase) = overlay_phases.get(&extracted_view.retained_view_entity) else {
        return;
    };
    if overlay_phase.is_empty() {
        return;
    }
    let mask_phase = mask_phases.get(&extracted_view.retained_view_entity);

    // Sub-stage 1: clear reverse-Z depth to 0.0 and stencil to 0, then draw
    // mask geometry depth-only (no color attachment). Non-hair occluders are
    // binned before hair stencil writers.
    {
        let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("eyebrow_overlay_mask_pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &target.view,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(EYEBROW_OVERLAY_DEPTH_CLEAR),
                    store: StoreOp::Store,
                }),
                stencil_ops: Some(Operations {
                    load: LoadOp::Clear(EYEBROW_OVERLAY_STENCIL_CLEAR),
                    store: StoreOp::Store,
                }),
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        if let Some(viewport) = camera.viewport.as_ref() {
            render_pass.set_camera_viewport(viewport);
        }
        render_pass.set_stencil_reference(EYEBROW_OVERLAY_STENCIL_REFERENCE);

        if let Some(mask_phase) = mask_phase
            && !mask_phase.is_empty()
            && let Err(err) = mask_phase.render(&mut render_pass, world, view_entity)
        {
            error!("Error encountered while rendering the eyebrow overlay mask phase: {err:?}");
        }
    }

    // Sub-stage 2: draw overlay meshes over the main color target using the
    // loaded depth-stencil attachment: stencil Equal(1), depth Always,
    // back-face culling, alpha blending.
    {
        let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("eyebrow_overlay_color_pass"),
            color_attachments: &[Some(view_target.get_color_attachment())],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &target.view,
                depth_ops: Some(Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Discard,
                }),
                stencil_ops: Some(Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Discard,
                }),
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        if let Some(viewport) = camera.viewport.as_ref() {
            render_pass.set_camera_viewport(viewport);
        }
        render_pass.set_stencil_reference(EYEBROW_OVERLAY_STENCIL_REFERENCE);

        if let Err(err) = overlay_phase.render(&mut render_pass, world, view_entity) {
            error!("Error encountered while rendering the eyebrow overlay color phase: {err:?}");
        }
    }
}
