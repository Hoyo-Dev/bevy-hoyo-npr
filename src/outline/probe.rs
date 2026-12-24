//! Minimal `Core3d` custom multi-phase probe (`FND-07`).
//!
//! This probe validates the rendering plumbing required by later outline and
//! face passes without touching the production plugin composition root:
//!
//! - It registers a custom binned render phase ([`MultiphaseProbePhase`]) whose
//!   pipelines are specialized from `MeshPipeline`, so vertex buffer layouts,
//!   view/skin/morph bind group layouts and the built-in WESL skinning/morph
//!   modules are reused instead of re-declared.
//! - The pass runs in `Core3d` after `Core3dSystems::MainPass` (and before
//!   `Core3dSystems::EarlyPostProcess`), sharing the main depth attachment.
//! - It extrudes the selected meshes along their world-space normals and paints
//!   a high-contrast magenta debug color so pose/morph changes are easy to
//!   observe in offscreen captures.
//!
//! The plugin is mounted directly by `tests/multiphase_probe.rs` so it does not
//! interfere with `AnimeCharacterPlugin` / `MinimalPlugins` smoke tests or
//! concurrently developed material work.
//!
//! This is an **internal stage probe**: it is not part of the stable public
//! API and may move behind a feature flag or become `pub(crate)` in a later
//! release. Its symbols are `#[doc(hidden)]` so they do not appear in public
//! API docs while the integration test still compiles against them.

use std::{collections::HashMap, ops::Range};

use bevy::{
    asset::UntypedAssetId,
    camera::visibility::ViewVisibility,
    core_pipeline::{Core3d, Core3dSystems},
    log::error,
    pbr::{
        DrawMesh, MeshPipeline, MeshPipelineKey, MeshPipelineSystems, RenderMeshInstances,
        SetMeshBindGroup, SetMeshViewBindGroup, SetMeshViewBindingArrayBindGroup, ViewKeyCache,
    },
    prelude::*,
    render::{
        Extract, ExtractSchedule, GpuResourceAppExt, Render, RenderApp, RenderDebugFlags,
        RenderStartup, RenderSystems,
        batching::gpu_preprocessing::{GpuPreprocessingMode, GpuPreprocessingSupport},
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
            CachedRenderPipelineId, Face, PipelineCache, RenderPassDescriptor,
            RenderPipelineDescriptor, SpecializedMeshPipeline, SpecializedMeshPipelineError,
            SpecializedMeshPipelines, StoreOp,
        },
        renderer::{RenderContext, ViewQuery},
        sync_world::{MainEntity, MainEntityHashSet},
        view::{
            ExtractedView, NoIndirectDrawing, RenderVisibleEntities, RetainedViewEntity,
            ViewDepthStencilTexture, ViewTarget,
        },
    },
    shader::Shader,
};

/// Logical embedded path of the probe outline shader.
///
/// Internal stage probe: not stable public API (see module docs).
#[doc(hidden)]
pub const MULTIPHASE_PROBE_SHADER_PATH: &str =
    "embedded://bevy_hoyo_npr/shaders/multiphase_probe.wesl";

/// Debug color written by the probe outline pass (linear magenta).
///
/// Internal stage probe: not stable public API (see module docs).
#[doc(hidden)]
pub const MULTIPHASE_PROBE_DEBUG_COLOR: [f32; 4] = [1.0, 0.0, 1.0, 1.0];

/// Marker component selecting meshes drawn by the custom probe phase.
///
/// Internal stage probe: not stable public API (see module docs).
#[doc(hidden)]
#[derive(Component, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Component, Default)]
pub struct MultiphaseProbe;

/// Standalone plugin mounting the custom probe phase.
///
/// Add this plugin directly to a headless rendering app in tests. It is
/// intentionally not part of [`crate::AnimeCharacterPlugin`](struct@crate::AnimeCharacterPlugin).
/// Internal stage probe: not stable public API (see module docs).
#[doc(hidden)]
#[derive(Default)]
pub struct MultiphaseProbePlugin;

impl Plugin for MultiphaseProbePlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<MultiphaseProbe>();

        if !app.world().contains_resource::<AssetServer>() {
            return;
        }
        crate::register_embedded_shaders(app);

        if app.get_sub_app_mut(RenderApp).is_none() {
            return;
        }
        app.add_plugins(
            BinnedRenderPhasePlugin::<MultiphaseProbePhase, MeshPipeline>::new(
                RenderDebugFlags::default(),
            ),
        );

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_resource::<DrawFunctions<MultiphaseProbePhase>>()
            .add_render_command::<MultiphaseProbePhase, DrawMultiphaseProbe>()
            .init_gpu_resource::<RenderProbeEntities>()
            .init_gpu_resource::<QueuedProbeEntities>()
            .init_gpu_resource::<SpecializedMeshPipelines<MultiphaseProbePipeline>>()
            .add_systems(
                RenderStartup,
                init_multiphase_probe_pipeline.after(MeshPipelineSystems),
            )
            .add_systems(
                ExtractSchedule,
                (
                    extract_multiphase_probe_entities,
                    extract_multiphase_probe_phases,
                ),
            )
            .add_systems(
                Render,
                queue_multiphase_probe_meshes.in_set(RenderSystems::QueueMeshes),
            )
            .add_systems(
                Core3d,
                multiphase_probe_pass
                    .after(Core3dSystems::MainPass)
                    .before(Core3dSystems::EarlyPostProcess),
            );
    }
}

/// Render-world resource holding visible main-world entities carrying
/// [`MultiphaseProbe`].
#[derive(Resource, Default, Deref, DerefMut)]
struct RenderProbeEntities(MainEntityHashSet);

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProbeQueuedState {
    pipeline: CachedRenderPipelineId,
    layout: MeshVertexBufferLayoutRef,
    asset_id: UntypedAssetId,
    slabs: MeshSlabs,
    uniform_index: InputUniformIndex,
    batchable: bool,
}

/// Tracks the full queued state per view so visibility, mesh layout, slab or
/// material batching changes remove stale bins cleanly.
#[derive(Resource, Default, Deref, DerefMut)]
struct QueuedProbeEntities(HashMap<RetainedViewEntity, HashMap<MainEntity, ProbeQueuedState>>);

/// Render resource wrapping the reused [`MeshPipeline`] and probe shader.
#[derive(Resource, Clone)]
struct MultiphaseProbePipeline {
    mesh_pipeline: MeshPipeline,
    shader: Handle<Shader>,
}

/// Batch-set key for the probe phase, mirroring `Opaque3d`'s key shape so the
/// GPU preprocessing and mesh bind group preparation paths can reuse it.
///
/// Internal stage probe: not stable public API (see module docs).
#[doc(hidden)]
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MultiphaseProbeBatchSetKey {
    /// Specialized probe pipeline.
    pub pipeline: CachedRenderPipelineId,
    /// Draw function id.
    pub draw_function: DrawFunctionId,
    /// Mesh allocation slabs of the instance.
    pub slabs: MeshSlabs,
}

impl PhaseItemBatchSetKey for MultiphaseProbeBatchSetKey {
    fn indexed(&self) -> bool {
        self.slabs.index_slab_id.is_some()
    }
}

/// Bin key for the probe phase.
///
/// Internal stage probe: not stable public API (see module docs).
#[doc(hidden)]
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MultiphaseProbeBinKey {
    /// Mesh asset id.
    pub asset_id: UntypedAssetId,
}

/// Custom binned render phase item for the post-`MainPass` probe pass.
///
/// Internal stage probe: not stable public API (see module docs).
#[doc(hidden)]
pub struct MultiphaseProbePhase {
    /// Batch set key.
    pub batch_set_key: MultiphaseProbeBatchSetKey,
    /// Bin key.
    pub bin_key: MultiphaseProbeBinKey,
    /// Representative render entity and main-world entity.
    pub representative_entity: (Entity, MainEntity),
    /// Instance range covered by this item.
    pub batch_range: Range<u32>,
    /// Extra index (dynamic offset or indirect parameters).
    pub extra_index: PhaseItemExtraIndex,
}

impl PhaseItem for MultiphaseProbePhase {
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

    fn batch_range_and_extra_index_mut(&mut self) -> (&mut Range<u32>, &mut PhaseItemExtraIndex) {
        (&mut self.batch_range, &mut self.extra_index)
    }
}

impl CachedRenderPipelinePhaseItem for MultiphaseProbePhase {
    fn cached_pipeline(&self) -> CachedRenderPipelineId {
        self.batch_set_key.pipeline
    }
}

impl BinnedPhaseItem for MultiphaseProbePhase {
    type BinKey = MultiphaseProbeBinKey;
    type BatchSetKey = MultiphaseProbeBatchSetKey;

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

/// Draw command chain for probe meshes: reuses the standard mesh pipeline view,
/// mesh/skinning/morph, and indirect draw commands. No material bind group is
/// required because the probe fragment outputs a constant debug color.
type DrawMultiphaseProbe = (
    SetItemPipeline,
    SetMeshViewBindGroup<0>,
    SetMeshViewBindingArrayBindGroup<1>,
    SetMeshBindGroup<2>,
    DrawMesh,
);

/// Specializes the probe pipeline from [`MeshPipeline`].
///
/// `MeshPipeline::specialize` supplies the frozen mesh vertex layout, view
/// bind group layout, `MeshLayouts`-based skinning/morph bind group layout
/// (`setup_morph_and_skinning_defs`) and all skinning/morph shader defs. We
/// only swap the vertex/fragment shader entry points and disable depth writes
/// for the debug shell.
impl SpecializedMeshPipeline for MultiphaseProbePipeline {
    type Key = MeshPipelineKey;

    fn specialize(
        &self,
        key: Self::Key,
        layout: &MeshVertexBufferLayoutRef,
    ) -> Result<RenderPipelineDescriptor, SpecializedMeshPipelineError> {
        let mut descriptor = self.mesh_pipeline.specialize(key, layout)?;

        descriptor.label = Some("multiphase_probe_outline_pipeline".into());
        descriptor.vertex.shader = self.shader.clone();
        descriptor.vertex.entry_point = Some("vertex".into());
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader = self.shader.clone();
            fragment.entry_point = Some("fragment".into());
        }

        // Keep the inherited back-face culling (the synthetic Golden fixture
        // meshes are single-sided cards, so front-face culling would leave no
        // pixels). The shell is expanded in clip/world space along the vertex
        // normal by the shader and only tests against the shared main depth,
        // never writing to it.
        descriptor.primitive.cull_mode = Some(Face::Back);
        if let Some(depth_stencil) = descriptor.depth_stencil.as_mut() {
            depth_stencil.depth_write_enabled = Some(false);
        }

        Ok(descriptor)
    }
}

fn init_multiphase_probe_pipeline(
    mut commands: Commands,
    mesh_pipeline: Res<MeshPipeline>,
    asset_server: Res<AssetServer>,
) {
    let shader = asset_server.load(MULTIPHASE_PROBE_SHADER_PATH);
    commands.insert_resource(MultiphaseProbePipeline {
        mesh_pipeline: mesh_pipeline.clone(),
        shader,
    });
}

fn extract_multiphase_probe_entities(
    mut probe_entities: ResMut<RenderProbeEntities>,
    query: Extract<Query<(Entity, &ViewVisibility), With<MultiphaseProbe>>>,
) {
    probe_entities.clear();
    for (entity, visibility) in &query {
        if visibility.get() {
            probe_entities.insert(MainEntity::from(entity));
        }
    }
}

#[allow(clippy::type_complexity)]
fn extract_multiphase_probe_phases(
    mut phases: ResMut<ViewBinnedRenderPhases<MultiphaseProbePhase>>,
    mut queued_entities: ResMut<QueuedProbeEntities>,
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
        phases.prepare_for_new_frame(retained_view_entity, gpu_preprocessing_mode);
        live_views.insert(MainEntity::from(main_entity));
    }

    queued_entities.retain(|view, _| live_views.contains(&view.main_entity));
    phases.retain(|view, _| live_views.contains(&view.main_entity));
}

#[allow(clippy::too_many_arguments)]
fn queue_multiphase_probe_meshes(
    probe_entities: Res<RenderProbeEntities>,
    render_mesh_instances: Res<RenderMeshInstances>,
    render_meshes: Res<RenderAssets<RenderMesh>>,
    mesh_allocator: Res<MeshAllocator>,
    view_key_cache: Res<ViewKeyCache>,
    probe_pipeline: Res<MultiphaseProbePipeline>,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedMeshPipelines<MultiphaseProbePipeline>>,
    draw_functions: Res<DrawFunctions<MultiphaseProbePhase>>,
    mut probe_phases: ResMut<ViewBinnedRenderPhases<MultiphaseProbePhase>>,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut queued_entities: ResMut<QueuedProbeEntities>,
    views: Query<(&ExtractedView, &RenderVisibleEntities)>,
) {
    let draw_function = draw_functions.read().id::<DrawMultiphaseProbe>();

    for (view, visible_entities) in &views {
        let Some(phase) = probe_phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let Some(view_key) = view_key_cache.get(&view.retained_view_entity) else {
            continue;
        };
        let Some(mesh_class) = visible_entities.get::<Mesh3d>() else {
            continue;
        };

        let visible_probe_entities: Vec<(Entity, MainEntity)> = mesh_class
            .entities_cpu_culling
            .iter()
            .copied()
            .chain(
                mesh_class
                    .entities_gpu_culling
                    .iter()
                    .map(|(&main_entity, &render_entity)| (render_entity, main_entity)),
            )
            .filter(|&(_, main_entity)| probe_entities.contains(&main_entity))
            .collect();

        let previous = queued_entities
            .entry(view.retained_view_entity)
            .or_default();
        let previous_snapshot: Vec<MainEntity> = previous.keys().copied().collect();
        for main_entity in previous_snapshot {
            if !visible_probe_entities
                .iter()
                .any(|&(_, visible)| visible == main_entity)
            {
                phase.remove(main_entity);
                previous.remove(&main_entity);
            }
        }

        for (render_entity, main_entity) in visible_probe_entities {
            let new_state = (|| -> Option<ProbeQueuedState> {
                let mesh_instance = render_mesh_instances.render_mesh_queue_data(main_entity)?;
                let mesh = render_meshes.get(mesh_instance.mesh_asset_id())?;
                let slabs = mesh_allocator.mesh_slabs(&mesh_instance.mesh_asset_id())?;
                let mesh_key = *view_key | MeshPipelineKey::from_bits_retain(mesh.key_bits.bits());
                let pipeline_id = match pipelines.specialize(
                    &pipeline_cache,
                    &probe_pipeline,
                    mesh_key,
                    &mesh.layout,
                ) {
                    Ok(pipeline_id) => pipeline_id,
                    Err(err) => {
                        error!("multiphase probe pipeline specialization failed: {err}");
                        return None;
                    }
                };
                Some(ProbeQueuedState {
                    pipeline: pipeline_id,
                    layout: mesh.layout.clone(),
                    asset_id: mesh_instance.mesh_asset_id().untyped(),
                    slabs,
                    uniform_index: mesh_instance.current_uniform_index,
                    batchable: mesh_instance.should_batch(),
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
                MultiphaseProbeBatchSetKey {
                    pipeline: new_state.pipeline,
                    draw_function,
                    slabs: new_state.slabs,
                },
                MultiphaseProbeBinKey {
                    asset_id: new_state.asset_id,
                },
                (render_entity, main_entity),
                new_state.uniform_index,
                BinnedRenderPhaseType::mesh(new_state.batchable, &gpu_preprocessing_support),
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

fn multiphase_probe_pass(
    world: &World,
    view: ViewQuery<(
        &ExtractedCamera,
        &ExtractedView,
        &ViewTarget,
        &ViewDepthStencilTexture,
    )>,
    probe_phases: Res<ViewBinnedRenderPhases<MultiphaseProbePhase>>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();
    let (camera, extracted_view, target, depth) = view.into_inner();

    let Some(probe_phase) = probe_phases.get(&extracted_view.retained_view_entity) else {
        return;
    };
    if probe_phase.is_empty() {
        return;
    }

    let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("multiphase_probe_pass"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    if let Some(viewport) = camera.viewport.as_ref() {
        render_pass.set_camera_viewport(viewport);
    }

    if let Err(err) = probe_phase.render(&mut render_pass, world, view_entity) {
        error!("Error encountered while rendering the multiphase probe phase: {err:?}");
    }
}
