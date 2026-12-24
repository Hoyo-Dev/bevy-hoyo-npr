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
    ecs::system::{SystemParamItem, lifetimeless::SRes},
    log::error,
    mesh::{MeshVertexAttributeId, VertexFormat},
    pbr::{
        DrawMesh, MeshPipeline, MeshPipelineKey, MeshPipelineSystems, PreparedMaterial,
        RenderMaterialInstances, RenderMeshInstances, SetMaterialBindGroup, SetMeshBindGroup,
        SetMeshViewBindGroup, SetMeshViewBindingArrayBindGroup, ViewKeyCache,
    },
    prelude::*,
    render::{
        Extract, ExtractSchedule, GpuResourceAppExt, Render, RenderApp, RenderDebugFlags,
        RenderStartup, RenderSystems,
        batching::gpu_preprocessing::{GpuPreprocessingMode, GpuPreprocessingSupport},
        camera::ExtractedCamera,
        erased_render_asset::ErasedRenderAssets,
        material_bind_groups::material_uses_bindless_resources,
        mesh::{
            MeshVertexBufferLayoutRef, RenderMesh,
            allocator::{MeshAllocator, MeshSlabs},
        },
        render_asset::RenderAssets,
        render_phase::{
            AddRenderCommand, BinnedPhaseItem, BinnedRenderPhasePlugin, BinnedRenderPhaseType,
            CachedRenderPipelinePhaseItem, DrawFunctionId, DrawFunctions, InputUniformIndex,
            PhaseItem, PhaseItemBatchSetKey, PhaseItemExtraIndex, RenderCommand,
            RenderCommandResult, SetItemPipeline, TrackedRenderPass, ViewBinnedRenderPhases,
        },
        render_resource::{
            AsBindGroup, BindGroup, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
            BindGroupLayoutEntry, BindingType, Buffer, BufferBindingType, BufferInitDescriptor,
            BufferUsages, CachedRenderPipelineId, Face, PipelineCache, RenderPassDescriptor,
            RenderPipelineDescriptor, ShaderStages, SpecializedMeshPipeline,
            SpecializedMeshPipelineError, SpecializedMeshPipelines, StoreOp, VertexAttribute,
        },
        renderer::{RenderContext, RenderDevice, ViewQuery},
        sync_world::{MainEntity, MainEntityHashSet},
        view::{
            ExtractedView, NoIndirectDrawing, RenderVisibleEntities, RetainedViewEntity,
            ViewDepthStencilTexture, ViewTarget,
        },
    },
    shader::{Shader, ShaderDefVal},
};

use crate::{
    AnimeCharacterMaterial, AnimeMaterialPreset, AnimeOutline, AnimeOutlineSettings, AnimePreset,
    outline_weight_channel_code, resolve_outline_weight_channel, smooth_normal_attribute,
};

use super::AnimeRenderSet;

/// Logical embedded path of the `AnimeOutlinePhase` shader.
pub const ANIME_OUTLINE_SHADER_PATH: &str = "embedded://bevy_hoyo_npr/shaders/anime_outline.wesl";

/// Legacy OUT-03 debug outline color (linear) kept for API compatibility.
///
/// OUT-04 replaced the debug output with the production preset colors
/// (`GENSHIN_OUTLINE_PALETTE` / dynamic ZZZ HSV darkening).
pub const ANIME_OUTLINE_DEBUG_COLOR_GENSHIN: [f32; 4] = [1.0, 0.0, 1.0, 1.0];

/// Legacy OUT-03 debug outline color (linear) kept for API compatibility.
pub const ANIME_OUTLINE_DEBUG_COLOR_ZZZ: [f32; 4] = [0.0, 1.0, 1.0, 1.0];

/// Bind group index of the shared `AnimeCharacterMaterial` layout.
const MATERIAL_BIND_GROUP_INDEX: usize = 3;
/// Bind group index of the per-settings outline uniform.
const OUTLINE_SETTINGS_BIND_GROUP_INDEX: usize = 4;

/// Packed, hashable `AnimeOutlineSettings` passed to the outline shader.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AnimeOutlineSettingsKey {
    width_bits: u32,
    depth_min_bits: u32,
    depth_max_bits: u32,
    z_bias_bits: u32,
    weight_channel: u32,
    /// Optional per-material Genshin five-zone outline palette override, stored
    /// as raw `f32` bit patterns so the key remains hashable/orderable.
    palette_bits: Option<[[u32; 3]; 5]>,
}

/// WGSL `AnimeOutlineUniform` wire size: params (16) + options (16) +
/// palette `array<vec4<f32>, 5>` (80) = 112 bytes.
const OUTLINE_UNIFORM_BYTES: usize = 112;

impl AnimeOutlineSettingsKey {
    /// Resolve `Auto` from `preset` and include an optional per-material
    /// palette override.
    fn from_settings_and_palette(
        settings: &AnimeOutlineSettings,
        preset: AnimePreset,
        palette: Option<[[f32; 3]; 5]>,
    ) -> Self {
        let resolved = resolve_outline_weight_channel(preset, settings.vertex_color_weight);
        let palette_bits = palette.map(|colors| {
            colors.map(|color| [color[0].to_bits(), color[1].to_bits(), color[2].to_bits()])
        });
        Self {
            width_bits: settings.width.to_bits(),
            depth_min_bits: settings.depth_min.to_bits(),
            depth_max_bits: settings.depth_max.to_bits(),
            z_bias_bits: settings.z_bias.to_bits(),
            weight_channel: outline_weight_channel_code(resolved),
            palette_bits,
        }
    }

    /// 112-byte uniform payload matching `AnimeOutlineUniform` in WESL.
    fn uniform_bytes(self) -> [u8; OUTLINE_UNIFORM_BYTES] {
        let mut bytes = [0u8; OUTLINE_UNIFORM_BYTES];
        bytes[0..4].copy_from_slice(&f32::from_bits(self.width_bits).to_le_bytes());
        bytes[4..8].copy_from_slice(&f32::from_bits(self.depth_min_bits).to_le_bytes());
        bytes[8..12].copy_from_slice(&f32::from_bits(self.depth_max_bits).to_le_bytes());
        bytes[12..16].copy_from_slice(&f32::from_bits(self.z_bias_bits).to_le_bytes());
        bytes[16..20].copy_from_slice(&self.weight_channel.to_le_bytes());
        if let Some(palette) = self.palette_bits {
            bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
            for (zone, color) in palette.iter().enumerate() {
                let base = 32 + zone * 16;
                for (channel, bits) in color.iter().enumerate() {
                    let offset = base + channel * 4;
                    bytes[offset..offset + 4].copy_from_slice(&bits.to_le_bytes());
                }
            }
        }
        bytes
    }
}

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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OutlineExtractInfo {
    preset: u8,
    settings: AnimeOutlineSettingsKey,
}

/// Render-world resource holding visible extracted outline entities.
#[derive(Resource, Default, Deref, DerefMut)]
struct RenderOutlineEntities(HashMap<MainEntity, OutlineExtractInfo>);

/// Full queued state for one outline entity in a view.
///
/// The mesh vertex layout is part of the identity on purpose: runtime
/// `_SMOOTH_NORMAL` generation changes the interleaved vertex stride (for
/// example `24 -> 40` bytes), which changes both the specialized pipeline and
/// the mesh allocator slabs. Storing only [`OutlineExtractInfo`] would skip
/// re-queuing and leave the previous pipeline/slab/bindings in the binned phase.
#[derive(Clone, Debug, PartialEq, Eq)]
struct OutlineQueuedState {
    info: OutlineExtractInfo,
    pipeline: CachedRenderPipelineId,
    layout: MeshVertexBufferLayoutRef,
    asset_id: UntypedAssetId,
    slabs: MeshSlabs,
    material_bind_group_index: Option<u32>,
    uniform_index: InputUniformIndex,
    batchable: bool,
}

/// Tracks what is currently binned per view together with the full queued
/// state so visibility, settings, preset, material, mesh asset or vertex layout
/// changes remove/re-add stale bins cleanly.
#[derive(Resource, Default, Deref, DerefMut)]
struct QueuedOutlineEntities(HashMap<RetainedViewEntity, HashMap<MainEntity, OutlineQueuedState>>);

/// Render resource wrapping the reused [`MeshPipeline`] and outline shader.
#[derive(Resource, Clone)]
struct AnimeOutlinePipeline {
    mesh_pipeline: MeshPipeline,
    shader: Handle<Shader>,
    material_layout: BindGroupLayoutDescriptor,
    settings_layout: BindGroupLayoutDescriptor,
    /// Whether the shared `AnimeCharacterMaterial` bind group uses Bevy's
    /// bindless layout on the current device (PERF-01).
    bindless: bool,
}

/// GPU bind group layout for the per-settings outline uniform (group 4).
#[derive(Resource, Clone)]
struct AnimeOutlineSettingsLayout {
    layout: BindGroupLayout,
}

/// Per-frame settings uniform bind groups keyed by packed settings.
#[derive(Resource, Default)]
struct RenderOutlineSettingsBindGroups {
    entries: HashMap<AnimeOutlineSettingsKey, (Buffer, BindGroup)>,
}

fn outline_settings_layout_descriptor() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "anime_outline_settings_layout",
        &[BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    )
}

/// Pipeline specialization key: the inherited [`MeshPipelineKey`] plus the
/// static preset selector and per-settings layout.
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
    /// Material bind group index of the shared `AnimeCharacterMaterial`.
    /// Keeps entities with different materials out of the same batch set.
    pub material_bind_group_index: Option<u32>,
    /// Packed `AnimeOutlineSettings` bound at group 4.
    pub outline_settings: AnimeOutlineSettingsKey,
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
/// view, mesh/skinning/morph bind groups, the shared main
/// `AnimeCharacterMaterial` bind group (group 3), the outline settings uniform
/// bind group (group 4) and indirect draw commands.
type DrawAnimeOutline = (
    SetItemPipeline,
    SetMeshViewBindGroup<0>,
    SetMeshViewBindingArrayBindGroup<1>,
    SetMeshBindGroup<2>,
    SetMaterialBindGroup<MATERIAL_BIND_GROUP_INDEX>,
    SetAnimeOutlineSettingsBindGroup,
    DrawMesh,
);

/// Binds the per-settings outline uniform at group 4 for an outline phase item.
struct SetAnimeOutlineSettingsBindGroup;

impl RenderCommand<AnimeOutlinePhase> for SetAnimeOutlineSettingsBindGroup {
    type Param = SRes<RenderOutlineSettingsBindGroups>;
    type ViewQuery = ();
    type ItemQuery = ();

    #[inline]
    fn render<'w>(
        item: &AnimeOutlinePhase,
        _view: (),
        _item_query: Option<()>,
        bind_groups: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let bind_groups = bind_groups.into_inner();
        let Some((_, bind_group)) = bind_groups
            .entries
            .get(&item.batch_set_key.outline_settings)
        else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(OUTLINE_SETTINGS_BIND_GROUP_INDEX, bind_group, &[]);
        RenderCommandResult::Success
    }
}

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
        descriptor.vertex.shader_defs.push(ShaderDefVal::UInt(
            "MATERIAL_BIND_GROUP".into(),
            MATERIAL_BIND_GROUP_INDEX as u32,
        ));
        if self.bindless {
            descriptor.vertex.shader_defs.push("BINDLESS".into());
        }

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
                // `OutlineVertex.smooth_normal` is declared at the fixed
                // shader location 8 (after MeshPipeline's 0..=7 attributes),
                // independent of whether optional skinning/tangent/color
                // attributes are present on this mesh.
                let smooth_normal_shader_location = 8;
                if let Some(buffer) = descriptor.vertex.buffers.last_mut() {
                    buffer.attributes.push(VertexAttribute {
                        format: source_attribute.format,
                        offset: source_attribute.offset,
                        shader_location: smooth_normal_shader_location,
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
            fragment.shader_defs.push(ShaderDefVal::UInt(
                "MATERIAL_BIND_GROUP".into(),
                MATERIAL_BIND_GROUP_INDEX as u32,
            ));
            if self.bindless {
                fragment.shader_defs.push("BINDLESS".into());
            }
        }

        // Reuse the main material bind group layout at group 3 and add the
        // per-settings outline uniform layout at group 4.
        descriptor.set_layout(MATERIAL_BIND_GROUP_INDEX, self.material_layout.clone());
        descriptor.set_layout(
            OUTLINE_SETTINGS_BIND_GROUP_INDEX,
            self.settings_layout.clone(),
        );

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
    render_device: Res<RenderDevice>,
) {
    let shader = asset_server.load(ANIME_OUTLINE_SHADER_PATH);
    let bindless = material_uses_bindless_resources::<AnimeCharacterMaterial>(&render_device);
    let material_layout =
        <AnimeCharacterMaterial as AsBindGroup>::bind_group_layout_descriptor(&render_device);
    let settings_layout = outline_settings_layout_descriptor();
    let settings_bgl = render_device
        .create_bind_group_layout(settings_layout.label.as_ref(), &settings_layout.entries);
    commands.insert_resource(AnimeOutlineSettingsLayout {
        layout: settings_bgl,
    });
    commands.insert_resource(AnimeOutlinePipeline {
        mesh_pipeline: mesh_pipeline.clone(),
        shader,
        material_layout,
        settings_layout,
        bindless,
    });
}

/// Builds one uniform buffer + bind group per unique extracted settings key.
fn prepare_anime_outline_settings_bind_groups(
    render_device: Res<RenderDevice>,
    outline_entities: Res<RenderOutlineEntities>,
    settings_layout: Res<AnimeOutlineSettingsLayout>,
    mut bind_groups: ResMut<RenderOutlineSettingsBindGroups>,
) {
    bind_groups.entries.clear();
    let mut prepared = std::collections::HashSet::new();
    for info in outline_entities.values() {
        let key = info.settings;
        if !prepared.insert(key) {
            continue;
        }
        let bytes = key.uniform_bytes();
        let buffer = render_device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("anime_outline_settings_uniform"),
            contents: &bytes,
            usage: BufferUsages::UNIFORM,
        });
        let bind_group = render_device.create_bind_group(
            "anime_outline_settings_bind_group",
            &settings_layout.layout,
            &[BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        );
        bind_groups.entries.insert(key, (buffer, bind_group));
    }
}

#[allow(clippy::type_complexity)]
fn extract_anime_outline_entities(
    mut outline_entities: ResMut<RenderOutlineEntities>,
    materials: Option<Extract<Res<Assets<AnimeCharacterMaterial>>>>,
    query: Extract<
        Query<
            (
                Entity,
                &ViewVisibility,
                Option<&AnimeOutlineSettings>,
                Option<&AnimeMaterialPreset>,
                Option<&MeshMaterial3d<AnimeCharacterMaterial>>,
            ),
            With<AnimeOutline>,
        >,
    >,
) {
    outline_entities.clear();
    let material_assets: Option<&Assets<AnimeCharacterMaterial>> =
        materials.as_deref().map(|assets| &**assets);
    for (entity, visibility, settings, preset_override, character_material) in &query {
        // Ordinary `StandardMaterial` (or otherwise non-character) meshes
        // never enter the outline queue, even if they carry the marker.
        let Some(character_material) = character_material else {
            continue;
        };
        if !anime_outline_entity_selected(visibility.get(), true, settings) {
            continue;
        }
        let material_asset = material_assets.and_then(|assets| assets.get(&character_material.0));
        let preset = material_asset
            .map(|material| material.preset)
            .or_else(|| preset_override.map(|preset| preset.preset))
            .unwrap_or_default();
        let palette = material_asset.and_then(|material| material.outline_palette);
        let settings = settings.cloned().unwrap_or_default();
        let packed = AnimeOutlineSettingsKey::from_settings_and_palette(&settings, preset, palette);
        let preset_code = if matches!(preset, AnimePreset::ZzzHybridPbr) {
            1
        } else {
            0
        };
        outline_entities.insert(
            MainEntity::from(entity),
            OutlineExtractInfo {
                preset: preset_code,
                settings: packed,
            },
        );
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
    render_material_instances: Res<RenderMaterialInstances>,
    render_materials: Res<ErasedRenderAssets<PreparedMaterial>>,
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
        let previous_snapshot: Vec<(MainEntity, OutlineExtractInfo)> = previous
            .iter()
            .map(|(&entity, state)| (entity, state.info))
            .collect();
        for (main_entity, previous_info) in previous_snapshot {
            let current = visible_outline_entities
                .iter()
                .find(|&&(_, visible, _)| visible == main_entity)
                .map(|&(_, _, info)| info);
            if current != Some(previous_info) {
                phase.remove(main_entity);
                previous.remove(&main_entity);
            }
        }

        for (render_entity, main_entity, info) in visible_outline_entities {
            let new_state = (|| -> Option<OutlineQueuedState> {
                let material_instance = render_material_instances.instances.get(&main_entity)?;
                let material = render_materials.get(material_instance.asset_id)?;
                let mesh_instance = render_mesh_instances.render_mesh_queue_data(main_entity)?;
                let mesh = render_meshes.get(mesh_instance.mesh_asset_id())?;
                let slabs = mesh_allocator.mesh_slabs(&mesh_instance.mesh_asset_id())?;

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
                        return None;
                    }
                };

                Some(OutlineQueuedState {
                    info,
                    pipeline: pipeline_id,
                    layout: mesh.layout.clone(),
                    asset_id: mesh_instance.mesh_asset_id().untyped(),
                    slabs,
                    material_bind_group_index: Some(material.binding.group.0),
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
                AnimeOutlineBatchSetKey {
                    pipeline: new_state.pipeline,
                    draw_function,
                    slabs: new_state.slabs,
                    material_bind_group_index: new_state.material_bind_group_index,
                    outline_settings: new_state.info.settings,
                },
                AnimeOutlineBinKey {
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
        .init_gpu_resource::<RenderOutlineSettingsBindGroups>()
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
            prepare_anime_outline_settings_bind_groups.in_set(RenderSystems::PrepareResources),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::smooth_normals::apply_smooth_normals;
    use bevy::{
        asset::RenderAssetUsages,
        mesh::{Mesh, PrimitiveTopology},
        render::mesh::MeshVertexBufferLayouts,
    };

    #[test]
    fn smooth_normal_insertion_changes_outline_relevant_vertex_layout() {
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
        );
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0_f32, 0.0, 0.0]]);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0_f32, 0.0, 1.0]]);

        let mut layouts = MeshVertexBufferLayouts::default();
        let before = mesh.get_mesh_vertex_buffer_layout(&mut layouts);
        assert_eq!(before.0.layout().array_stride, 24);
        assert!(!before.0.contains(smooth_normal_attribute()));

        let result = apply_smooth_normals(&mut mesh, "tests/outline_layout", None);
        assert!(result.generated);
        let after = mesh.get_mesh_vertex_buffer_layout(&mut layouts);
        assert_eq!(after.0.layout().array_stride, 40);
        assert!(after.0.contains(smooth_normal_attribute()));
        assert_ne!(
            before, after,
            "inserting _SMOOTH_NORMAL must produce a distinct mesh layout identity"
        );
    }

    #[test]
    fn outline_settings_palette_packs_into_uniform_payload() {
        let settings = AnimeOutlineSettings {
            width: 2.5,
            ..AnimeOutlineSettings::default()
        };
        let default_key = AnimeOutlineSettingsKey::from_settings_and_palette(
            &settings,
            AnimePreset::GenshinClassic,
            None,
        );
        let default_bytes = default_key.uniform_bytes();
        assert_eq!(default_bytes.len(), OUTLINE_UNIFORM_BYTES);
        assert_eq!(&default_bytes[20..24], &0u32.to_le_bytes());
        assert!(default_bytes[32..].iter().all(|byte| *byte == 0));

        let palette = [
            [0.031, 0.026, 0.051],
            [0.1, 0.2, 0.3],
            [0.4, 0.5, 0.6],
            [0.7, 0.8, 0.9],
            [0.11, 0.12, 0.13],
        ];
        let key = AnimeOutlineSettingsKey::from_settings_and_palette(
            &settings,
            AnimePreset::GenshinClassic,
            Some(palette),
        );
        assert_ne!(key, default_key);
        let bytes = key.uniform_bytes();
        assert_eq!(&bytes[20..24], &1u32.to_le_bytes());
        for (zone, color) in palette.iter().enumerate() {
            let base = 32 + zone * 16;
            for (channel, expected) in color.iter().enumerate() {
                let offset = base + channel * 4;
                let actual = f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
                assert_eq!(actual.to_bits(), expected.to_bits());
            }
            let alpha = f32::from_le_bytes(bytes[base + 12..base + 16].try_into().unwrap());
            assert_eq!(alpha, 0.0);
        }
    }
}
