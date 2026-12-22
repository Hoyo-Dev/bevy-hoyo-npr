//! `AnimeOutlinePhase` custom `Core3d` render phase skeleton (`OUT-03`).
//!
//! This is the production successor of the FND-07 `MultiphaseProbePlugin`
//! probe. It mounts a binned render phase whose pipelines are specialized from
//! [`MeshPipeline`], so the frozen mesh vertex layout, view/skin/morph bind
//! group layouts (`MeshLayouts`) and the built-in WESL skinning/morph modules
//! are reused instead of being re-declared:
//!
//! - Only meshes that carry [`AnimeOutline`] **and** whose
//!   [`AnimeOutlineSettings`] is missing or has `enabled == true` are queued.
//!   Regular `StandardMaterial` meshes never enter this phase.
//! - The pass runs in `Core3d` after [`Core3dSystems::MainPass`] and before
//!   [`AnimeRenderSet::EyebrowOverlay`] / `EarlyPostProcess`, sharing the main
//!   pass depth attachment (no dedicated depth texture is created).
//! - The pipeline culls front faces (`Face::Front`) so an expanded back-face
//!   shell is drawn, and disables depth writes while keeping the main depth
//!   test.
//! - The vertex stage optionally reads `_SMOOTH_NORMAL` (octahedral
//!   tangent-space decode + transformed TBN) and safely falls back to the
//!   regular `NORMAL` when the attribute or tangent basis is missing.
//! - The fragment stage outputs a high-contrast debug color (magenta for
//!   `GenshinClassic`, cyan for `ZzzHybridPbr`). FOV-constant expansion and the
//!   production preset outline color formulas are owned by `OUT-04`.

use std::{collections::HashMap, ops::Range};

use bevy::{
    asset::UntypedAssetId,
    camera::visibility::ViewVisibility,
    core_pipeline::{Core3d, Core3dSystems},
    log::error,
    mesh::{MeshVertexAttributeId, VertexFormat},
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
            CachedRenderPipelinePhaseItem, DrawFunctionId, DrawFunctions, PhaseItem,
            PhaseItemBatchSetKey, PhaseItemExtraIndex, SetItemPipeline, ViewBinnedRenderPhases,
        },
        render_resource::{
            CachedRenderPipelineId, Face, PipelineCache, RenderPassDescriptor,
            RenderPipelineDescriptor, SpecializedMeshPipeline, SpecializedMeshPipelineError,
            SpecializedMeshPipelines, StoreOp, VertexAttribute,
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

use crate::{
    AnimeMaterialPreset, AnimeOutline, AnimeOutlineSettings, AnimePreset, smooth_normal_attribute,
};

use super::AnimeRenderSet;

/// Logical embedded path of the `AnimeOutlinePhase` shader.
pub const ANIME_OUTLINE_SHADER_PATH: &str = "embedded://bevy_hoyo_npr/shaders/anime_outline.wesl";

/// Debug outline color (linear) written for the `GenshinClassic` preset.
pub const ANIME_OUTLINE_DEBUG_COLOR_GENSHIN: [f32; 4] = [1.0, 0.0, 1.0, 1.0];

/// Debug outline color (linear) written for the `ZzzHybridPbr` preset.
pub const ANIME_OUTLINE_DEBUG_COLOR_ZZZ: [f32; 4] = [0.0, 1.0, 1.0, 1.0];

/// Shader-def pushed when the specialized mesh provides `_SMOOTH_NORMAL`.
///
/// Bevy's [`MeshPipeline`] has no built-in shader-def for custom vertex
/// attributes; this is the single implementation adaptation required to bind
/// the optional attribute at shader location 8.
pub const ANIME_OUTLINE_SMOOTH_NORMAL_SHADER_DEF: &str = "HAS_SMOOTH_NORMAL";

/// Whether outline rendering is enabled for an entity's optional settings.
///
/// A missing [`AnimeOutlineSettings`] component is treated as the default
/// (enabled) configuration.
pub fn anime_outline_settings_enabled(settings: Option<&AnimeOutlineSettings>) -> bool {
    settings.is_none_or(|settings| settings.enabled)
}

/// Pure extraction filter shared by the extract system and CPU tests.
///
/// An entity enters the outline phase only when it is visible, carries the
/// [`AnimeOutline`] marker and is not explicitly disabled through
/// [`AnimeOutlineSettings::enabled`].
pub fn anime_outline_entity_selected(
    visible: bool,
    has_marker: bool,
    settings: Option<&AnimeOutlineSettings>,
) -> bool {
    visible && has_marker && anime_outline_settings_enabled(settings)
}

/// Extract metadata stored per marked main-world entity.
#[derive(Clone, Copy, Debug, Default)]
struct OutlineExtractInfo {
    preset: u8,
}

/// Render-world resource holding visible extracted outline entities.
#[derive(Resource, Default, Deref, DerefMut)]
struct RenderOutlineEntities(HashMap<MainEntity, OutlineExtractInfo>);

/// Tracks which main entities are currently binned per view so visibility or
/// `AnimeOutlineSettings.enabled` changes remove stale bins cleanly.
#[derive(Resource, Default, Deref, DerefMut)]
struct QueuedOutlineEntities(HashMap<RetainedViewEntity, MainEntityHashSet>);

/// Render resource wrapping the reused [`MeshPipeline`] and outline shader.
#[derive(Resource, Clone)]
struct AnimeOutlinePipeline {
    mesh_pipeline: MeshPipeline,
    shader: Handle<Shader>,
}

/// Pipeline specialization key: the inherited [`MeshPipelineKey`] plus the
/// static preset selector used by the `anime_outline.wesl` skeleton.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct AnimeOutlineKey {
    mesh_key: MeshPipelineKey,
    /// `0` = `PRESET_GENSHIN`, `1` = `PRESET_ZZZ`.
    preset: u8,
}

/// Batch-set key for the outline phase, mirroring `Opaque3d`'s key shape so
/// GPU preprocessing and mesh bind group preparation reuse the same paths.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AnimeOutlineBatchSetKey {
    /// Specialized outline pipeline.
    pub pipeline: CachedRenderPipelineId,
    /// Draw function id.
    pub draw_function: DrawFunctionId,
    /// Mesh allocation slabs of the instance.
    pub slabs: MeshSlabs,
}

impl PhaseItemBatchSetKey for AnimeOutlineBatchSetKey {
    fn indexed(&self) -> bool {
        self.slabs.index_slab_id.is_some()
    }
}

/// Bin key for the outline phase.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AnimeOutlineBinKey {
    /// Mesh asset id.
    pub asset_id: UntypedAssetId,
}

/// Custom binned render phase item for the post-`MainPass` outline pass.
pub struct AnimeOutlinePhase {
    /// Batch set key.
    pub batch_set_key: AnimeOutlineBatchSetKey,
    /// Bin key.
    pub bin_key: AnimeOutlineBinKey,
    /// Representative render entity and main-world entity.
    pub representative_entity: (Entity, MainEntity),
    /// Instance range covered by this item.
    pub batch_range: Range<u32>,
    /// Extra index (dynamic offset or indirect parameters).
    pub extra_index: PhaseItemExtraIndex,
}

impl PhaseItem for AnimeOutlinePhase {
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

impl CachedRenderPipelinePhaseItem for AnimeOutlinePhase {
    fn cached_pipeline(&self) -> CachedRenderPipelineId {
        self.batch_set_key.pipeline
    }
}

impl BinnedPhaseItem for AnimeOutlinePhase {
    type BinKey = AnimeOutlineBinKey;
    type BatchSetKey = AnimeOutlineBatchSetKey;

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

/// Draw command chain for outline meshes: reuses the standard mesh pipeline
/// view, mesh/skinning/morph bind groups and indirect draw commands. No
/// material bind group is required by the OUT-03 skeleton shader.
type DrawAnimeOutline = (
    SetItemPipeline,
    SetMeshViewBindGroup<0>,
    SetMeshViewBindingArrayBindGroup<1>,
    SetMeshBindGroup<2>,
    DrawMesh,
);

/// Specializes the outline pipeline from [`MeshPipeline`].
///
/// `MeshPipeline::specialize` supplies the frozen mesh vertex layout, view
/// bind group layout, `MeshLayouts`-based skinning/morph bind group layout
/// (`setup_morph_and_skinning_defs`) and all skinning/morph shader-defs. We
/// only swap the vertex/fragment shaders, select the preset shader-def, append
/// the optional `_SMOOTH_NORMAL` attribute from the existing mesh layout, and
/// configure front-face culling with depth writes disabled.
impl SpecializedMeshPipeline for AnimeOutlinePipeline {
    type Key = AnimeOutlineKey;

    fn specialize(
        &self,
        key: Self::Key,
        layout: &MeshVertexBufferLayoutRef,
    ) -> Result<RenderPipelineDescriptor, SpecializedMeshPipelineError> {
        let mut descriptor = self.mesh_pipeline.specialize(key.mesh_key, layout)?;

        descriptor.label = Some("anime_outline_phase_pipeline".into());
        descriptor.vertex.shader = self.shader.clone();
        descriptor.vertex.entry_point = Some("vertex".into());

        let preset_def = if key.preset == 1 {
            "PRESET_ZZZ"
        } else {
            "PRESET_GENSHIN"
        };
        descriptor.vertex.shader_defs.push(preset_def.into());

        // Reuse the mesh's existing vertex buffer layout: append the custom
        // `_SMOOTH_NORMAL` attribute at the next free shader location instead
        // of hand-declaring a custom vertex layout.
        if layout.0.contains(smooth_normal_attribute()) {
            let target_id: MeshVertexAttributeId = smooth_normal_attribute().into();
            if let Some(index) = layout
                .0
                .attribute_ids()
                .iter()
                .position(|attribute_id| *attribute_id == target_id)
                && let Some(source_attribute) = layout.0.layout().attributes.get(index)
            {
                let next_location = descriptor
                    .vertex
                    .buffers
                    .iter()
                    .flat_map(|buffer| buffer.attributes.iter())
                    .map(|attribute| attribute.shader_location)
                    .max()
                    .map_or(8, |location| location + 1);
                if let Some(buffer) = descriptor.vertex.buffers.last_mut() {
                    buffer.attributes.push(VertexAttribute {
                        format: source_attribute.format,
                        offset: source_attribute.offset,
                        shader_location: next_location,
                    });
                    descriptor
                        .vertex
                        .shader_defs
                        .push(ANIME_OUTLINE_SMOOTH_NORMAL_SHADER_DEF.into());
                }
            }
        }

        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader = self.shader.clone();
            fragment.entry_point = Some("fragment".into());
            fragment.shader_defs.push(preset_def.into());
        }

        // Inverted hull: cull front faces and draw the expanded back-face shell.
        descriptor.primitive.cull_mode = Some(Face::Front);
        if let Some(depth_stencil) = descriptor.depth_stencil.as_mut() {
            depth_stencil.depth_write_enabled = Some(false);
        }

        Ok(descriptor)
    }
}

/// Initializes the render-world pipeline resource after `MeshPipeline` exists.
fn init_anime_outline_pipeline(
    mut commands: Commands,
    mesh_pipeline: Res<MeshPipeline>,
    asset_server: Res<AssetServer>,
) {
    let shader = asset_server.load(ANIME_OUTLINE_SHADER_PATH);
    commands.insert_resource(AnimeOutlinePipeline {
        mesh_pipeline: mesh_pipeline.clone(),
        shader,
    });
}

#[allow(clippy::type_complexity)]
fn extract_anime_outline_entities(
    mut outline_entities: ResMut<RenderOutlineEntities>,
    query: Extract<
        Query<
            (
                Entity,
                &ViewVisibility,
                Option<&AnimeOutlineSettings>,
                Option<&AnimeMaterialPreset>,
            ),
            With<AnimeOutline>,
        >,
    >,
) {
    outline_entities.clear();
    for (entity, visibility, settings, preset_override) in &query {
        if !anime_outline_entity_selected(visibility.get(), true, settings) {
            continue;
        }
        let preset = if matches!(
            preset_override.map(|preset| preset.preset),
            Some(AnimePreset::ZzzHybridPbr)
        ) {
            1
        } else {
            0
        };
        outline_entities.insert(MainEntity::from(entity), OutlineExtractInfo { preset });
    }
}

#[allow(clippy::type_complexity)]
fn extract_anime_outline_phases(
    mut phases: ResMut<ViewBinnedRenderPhases<AnimeOutlinePhase>>,
    mut queued_entities: ResMut<QueuedOutlineEntities>,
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
fn queue_anime_outline_meshes(
    outline_entities: Res<RenderOutlineEntities>,
    render_mesh_instances: Res<RenderMeshInstances>,
    render_meshes: Res<RenderAssets<RenderMesh>>,
    mesh_allocator: Res<MeshAllocator>,
    view_key_cache: Res<ViewKeyCache>,
    outline_pipeline: Res<AnimeOutlinePipeline>,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedMeshPipelines<AnimeOutlinePipeline>>,
    draw_functions: Res<DrawFunctions<AnimeOutlinePhase>>,
    mut outline_phases: ResMut<ViewBinnedRenderPhases<AnimeOutlinePhase>>,
    gpu_preprocessing_support: Res<GpuPreprocessingSupport>,
    mut queued_entities: ResMut<QueuedOutlineEntities>,
    views: Query<(&ExtractedView, &RenderVisibleEntities)>,
) {
    let draw_function = draw_functions.read().id::<DrawAnimeOutline>();

    for (view, visible_entities) in &views {
        let Some(phase) = outline_phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let Some(view_key) = view_key_cache.get(&view.retained_view_entity) else {
            continue;
        };
        let Some(mesh_class) = visible_entities.get::<Mesh3d>() else {
            continue;
        };

        let visible_outline_entities: Vec<(Entity, MainEntity, OutlineExtractInfo)> = mesh_class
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
                outline_entities
                    .get(&main_entity)
                    .copied()
                    .map(|info| (render_entity, main_entity, info))
            })
            .collect();

        let previous = queued_entities
            .entry(view.retained_view_entity)
            .or_default();
        let previous_snapshot: Vec<MainEntity> = previous.iter().copied().collect();
        for main_entity in previous_snapshot {
            if !visible_outline_entities
                .iter()
                .any(|&(_, visible, _)| visible == main_entity)
            {
                phase.remove(main_entity);
                previous.remove(&main_entity);
            }
        }

        for (render_entity, main_entity, info) in visible_outline_entities {
            if previous.contains(&main_entity) {
                continue;
            }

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
            let pipeline_key = AnimeOutlineKey {
                mesh_key,
                preset: info.preset,
            };

            let pipeline_id = match pipelines.specialize(
                &pipeline_cache,
                &outline_pipeline,
                pipeline_key,
                &mesh.layout,
            ) {
                Ok(pipeline_id) => pipeline_id,
                Err(err) => {
                    error!("anime outline pipeline specialization failed: {err}");
                    continue;
                }
            };

            phase.add(
                AnimeOutlineBatchSetKey {
                    pipeline: pipeline_id,
                    draw_function,
                    slabs,
                },
                AnimeOutlineBinKey {
                    asset_id: mesh_instance.mesh_asset_id().untyped(),
                },
                (render_entity, main_entity),
                mesh_instance.current_uniform_index,
                BinnedRenderPhaseType::mesh(
                    mesh_instance.should_batch(),
                    &gpu_preprocessing_support,
                ),
            );
            previous.insert(main_entity);
        }
    }

    let live_views: Vec<RetainedViewEntity> = views
        .iter()
        .map(|(view, _)| view.retained_view_entity)
        .collect();
    queued_entities.retain(|view, _| live_views.contains(view));
}

fn anime_outline_pass(
    world: &World,
    view: ViewQuery<(
        &ExtractedCamera,
        &ExtractedView,
        &ViewTarget,
        &ViewDepthStencilTexture,
    )>,
    outline_phases: Res<ViewBinnedRenderPhases<AnimeOutlinePhase>>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();
    let (camera, extracted_view, target, depth) = view.into_inner();

    let Some(outline_phase) = outline_phases.get(&extracted_view.retained_view_entity) else {
        return;
    };
    if outline_phase.is_empty() {
        return;
    }

    let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("anime_outline_phase"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    if let Some(viewport) = camera.viewport.as_ref() {
        render_pass.set_camera_viewport(viewport);
    }

    if let Err(err) = outline_phase.render(&mut render_pass, world, view_entity) {
        error!("Error encountered while rendering the anime outline phase: {err:?}");
    }
}

/// Returns the vertex format used for `_SMOOTH_NORMAL` (kept here so the
/// pipeline and tests agree on the frozen attribute format).
pub const fn anime_outline_smooth_normal_format() -> VertexFormat {
    VertexFormat::Float32x4
}

/// Registers the render-world resources, systems and render-graph pass for
/// [`AnimeOutlinePhase`]. Called by [`super::AnimeOutlinePlugin`].
pub(crate) fn build_anime_outline_phase(app: &mut App) {
    app.add_plugins(
        BinnedRenderPhasePlugin::<AnimeOutlinePhase, MeshPipeline>::new(RenderDebugFlags::default()),
    );

    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app
        .init_resource::<DrawFunctions<AnimeOutlinePhase>>()
        .add_render_command::<AnimeOutlinePhase, DrawAnimeOutline>()
        .init_gpu_resource::<RenderOutlineEntities>()
        .init_gpu_resource::<QueuedOutlineEntities>()
        .init_gpu_resource::<SpecializedMeshPipelines<AnimeOutlinePipeline>>()
        .add_systems(
            RenderStartup,
            init_anime_outline_pipeline.after(MeshPipelineSystems),
        )
        .add_systems(
            ExtractSchedule,
            (extract_anime_outline_entities, extract_anime_outline_phases),
        )
        .add_systems(
            Render,
            queue_anime_outline_meshes.in_set(RenderSystems::QueueMeshes),
        );

    if render_app.get_schedule(Core3d).is_none() {
        return;
    }

    // Ordered after the built-in MainPass and before EarlyPostProcess; later
    // passes (e.g. FACE-01 EyebrowOverlay) anchor after AnimeRenderSet::Outline.
    render_app.configure_sets(
        Core3d,
        AnimeRenderSet::Outline
            .after(Core3dSystems::MainPass)
            .before(Core3dSystems::EarlyPostProcess),
    );
    render_app.add_systems(Core3d, anime_outline_pass.in_set(AnimeRenderSet::Outline));
}
