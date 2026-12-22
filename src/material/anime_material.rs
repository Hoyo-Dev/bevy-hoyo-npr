use std::num::NonZeroU64;

use bevy::{
    asset::Handle,
    image::Image,
    math::{UVec4, Vec3, Vec4},
    pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin},
    prelude::*,
    render::{
        mesh::MeshVertexBufferLayoutRef,
        render_resource::{
            AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
        },
    },
    shader::{ShaderDefVal, ShaderRef},
};

use crate::{AnimeMaterialConfig, AnimePreset};

use super::key::{AnimeMaterialKey, SHADER_DEF_TABLE};

/// Number of texture bindings declared by [`AnimeCharacterMaterial`].
pub const TEXTURE_SLOT_COUNT: usize = 6;
/// Number of sampler bindings declared by [`AnimeCharacterMaterial`].
pub const SAMPLER_SLOT_COUNT: usize = 6;
/// Logical embedded asset path of the material WESL shader.
pub const ANIME_MATERIAL_SHADER_PATH: &str = "embedded://bevy_hoyo_npr/shaders/anime_material.wesl";

/// Uniform payload bound at `@binding(0)` of the material bind group.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimeMaterialUniform {
    /// Encoded [`crate::AnimeMaterialKind`].
    pub material_kind: u32,
    /// Low 8 bits mirror [`AnimeMaterialKey`].
    pub flags: u32,
    /// Linear RGB specular color plus specular intensity.
    pub specular_color: [f32; 4],
    /// Linear RGB MatCap tint plus effective MatCap layer count.
    pub matcap_tint: [f32; 4],
    /// Encoded 4-channel swizzle of `packed_map_a`.
    pub swizzle_packed_map_a: [u32; 4],
    /// Encoded 4-channel swizzle of `packed_map_b`.
    pub swizzle_packed_map_b: [u32; 4],
    /// Encoded [`crate::PackedMapBRole`].
    pub packed_map_b_role: u32,
    /// Genshin Ramp shadow range.
    pub ramp_shadow_range: f32,
    /// Reserved, always zero.
    pub reserved: [f32; 3],
}

/// GPU wire layout matching the WGSL `AnimeMaterialUniform` struct.
#[derive(Clone, Debug, Default, PartialEq, ShaderType)]
struct AnimeMaterialUniformGpu {
    material_kind: u32,
    flags: u32,
    specular_color: Vec4,
    matcap_tint: Vec4,
    swizzle_packed_map_a: UVec4,
    swizzle_packed_map_b: UVec4,
    packed_map_b_role: u32,
    ramp_shadow_range: f32,
    reserved: Vec3,
}

impl AnimeMaterialUniform {
    /// Convert to the padded WGSL wire layout.
    fn to_gpu(&self) -> AnimeMaterialUniformGpu {
        AnimeMaterialUniformGpu {
            material_kind: self.material_kind,
            flags: self.flags,
            specular_color: Vec4::from_array(self.specular_color),
            matcap_tint: Vec4::from_array(self.matcap_tint),
            swizzle_packed_map_a: UVec4::from_array(self.swizzle_packed_map_a),
            swizzle_packed_map_b: UVec4::from_array(self.swizzle_packed_map_b),
            packed_map_b_role: self.packed_map_b_role,
            ramp_shadow_range: self.ramp_shadow_range,
            reserved: Vec3::from_array(self.reserved),
        }
    }

    /// Convert back from the padded WGSL wire layout.
    fn from_gpu(gpu: AnimeMaterialUniformGpu) -> Self {
        Self {
            material_kind: gpu.material_kind,
            flags: gpu.flags,
            specular_color: gpu.specular_color.to_array(),
            matcap_tint: gpu.matcap_tint.to_array(),
            swizzle_packed_map_a: gpu.swizzle_packed_map_a.to_array(),
            swizzle_packed_map_b: gpu.swizzle_packed_map_b.to_array(),
            packed_map_b_role: gpu.packed_map_b_role,
            ramp_shadow_range: gpu.ramp_shadow_range,
            reserved: gpu.reserved.to_array(),
        }
    }
}

// The frozen Rust field types use arrays (`[u32; 4]` / `[f32; 4]` / `[f32; 3]`)
// which map to WGSL `vec4<u32>` / `vec4<f32>` / `vec3<f32>` in the shader.
// Encoding/decoding is delegated to `AnimeMaterialUniformGpu` so the uniform
// layout satisfies WGSL's 16-byte stride rule for uniform buffers.
impl bevy::render::render_resource::ShaderType for AnimeMaterialUniform {
    type ExtraMetadata = bevy::render::render_resource::encase::private::StructMetadata<9>;
    const METADATA: bevy::render::render_resource::encase::private::Metadata<Self::ExtraMetadata> =
        <AnimeMaterialUniformGpu as bevy::render::render_resource::ShaderType>::METADATA;
    const UNIFORM_COMPAT_ASSERT: fn() =
        <AnimeMaterialUniformGpu as bevy::render::render_resource::ShaderType>::UNIFORM_COMPAT_ASSERT;

    fn size(&self) -> NonZeroU64 {
        Self::METADATA.min_size().0
    }
}

impl bevy::render::render_resource::ShaderSize for AnimeMaterialUniform {}

impl bevy::render::render_resource::encase::private::WriteInto for AnimeMaterialUniform {
    fn write_into<B: bevy::render::render_resource::encase::private::BufferMut>(
        &self,
        writer: &mut bevy::render::render_resource::encase::private::Writer<B>,
    ) {
        let gpu = self.to_gpu();
        bevy::render::render_resource::encase::private::WriteInto::write_into(&gpu, writer);
    }
}

impl bevy::render::render_resource::encase::private::ReadFrom for AnimeMaterialUniform {
    fn read_from<B: bevy::render::render_resource::encase::private::BufferRef>(
        &mut self,
        reader: &mut bevy::render::render_resource::encase::private::Reader<B>,
    ) {
        let mut gpu = AnimeMaterialUniformGpu::default();
        bevy::render::render_resource::encase::private::ReadFrom::read_from(&mut gpu, reader);
        *self = Self::from_gpu(gpu);
    }
}

impl bevy::render::render_resource::encase::private::CreateFrom for AnimeMaterialUniform {
    fn create_from<B: bevy::render::render_resource::encase::private::BufferRef>(
        reader: &mut bevy::render::render_resource::encase::private::Reader<B>,
    ) -> Self {
        let gpu = <AnimeMaterialUniformGpu as bevy::render::render_resource::encase::private::CreateFrom>::create_from(reader);
        Self::from_gpu(gpu)
    }
}

impl AnimeMaterialUniform {
    /// Pack `config` and material feature `flags` into the uniform layout.
    pub fn from_config(config: &AnimeMaterialConfig, flags: u32) -> Self {
        Self {
            material_kind: config.material_kind.code(),
            flags: flags & 0xFF,
            specular_color: [
                config.specular_color[0],
                config.specular_color[1],
                config.specular_color[2],
                config.specular_intensity,
            ],
            matcap_tint: [
                config.matcap_tint[0],
                config.matcap_tint[1],
                config.matcap_tint[2],
                config.matcap_layers as f32,
            ],
            swizzle_packed_map_a: config.swizzle_packed_map_a.to_uniform(),
            swizzle_packed_map_b: config.swizzle_packed_map_b.to_uniform(),
            packed_map_b_role: config.packed_map_b_role.code(),
            ramp_shadow_range: config.ramp_shadow_range,
            reserved: [0.0; 3],
        }
    }
}

impl Default for AnimeMaterialUniform {
    fn default() -> Self {
        Self::from_config(
            &AnimeMaterialConfig::default(),
            AnimeMaterialKey::default().bits(),
        )
    }
}

/// Standalone dual-preset character material with six texture slots.
///
/// This does not extend `StandardMaterial`; the layout is frozen by
/// `docs/architecture.md` §3.3 with six texture bindings (1, 3, 5, 7, 9, 11)
/// and six sampler bindings (2, 4, 6, 8, 10, 12).
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
#[bind_group_data(AnimeMaterialKey)]
pub struct AnimeCharacterMaterial {
    #[uniform(0, AnimeMaterialUniform)]
    pub uniform: AnimeMaterialUniform,
    #[texture(1)]
    #[sampler(2)]
    pub base_color: Handle<Image>,
    #[texture(3)]
    #[sampler(4)]
    pub normal: Option<Handle<Image>>,
    #[texture(5)]
    #[sampler(6)]
    pub packed_map_a: Option<Handle<Image>>,
    #[texture(7)]
    #[sampler(8)]
    pub packed_map_b: Option<Handle<Image>>,
    #[texture(9)]
    #[sampler(10)]
    pub ramp_lut: Handle<Image>,
    #[texture(11, dimension = "2d_array")]
    #[sampler(12)]
    pub matcap_array: Option<Handle<Image>>,
    pub preset: AnimePreset,
    pub config: AnimeMaterialConfig,
}

impl AnimeCharacterMaterial {
    /// Build a material from preset/config and six slot handles.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        preset: AnimePreset,
        config: AnimeMaterialConfig,
        base_color: Handle<Image>,
        normal: Option<Handle<Image>>,
        packed_map_a: Option<Handle<Image>>,
        packed_map_b: Option<Handle<Image>>,
        ramp_lut: Handle<Image>,
        matcap_array: Option<Handle<Image>>,
    ) -> Self {
        let key = AnimeMaterialKey::from_parts(
            preset,
            normal.is_some(),
            packed_map_b.is_some(),
            matcap_array.is_some(),
            &config,
        );
        let uniform = AnimeMaterialUniform::from_config(&config, key.bits());
        Self {
            uniform,
            base_color,
            normal,
            packed_map_a,
            packed_map_b,
            ramp_lut,
            matcap_array,
            preset,
            config,
        }
    }

    /// Bind-group specialization key for this material.
    pub fn key(&self) -> AnimeMaterialKey {
        AnimeMaterialKey::from(self)
    }
}

impl From<&AnimeCharacterMaterial> for AnimeMaterialKey {
    fn from(material: &AnimeCharacterMaterial) -> Self {
        AnimeMaterialKey::from_parts(
            material.preset,
            material.normal.is_some(),
            material.packed_map_b.is_some(),
            material.matcap_array.is_some(),
            &material.config,
        )
    }
}

impl Material for AnimeCharacterMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path(ANIME_MATERIAL_SHADER_PATH.into())
    }

    fn prepass_fragment_shader() -> ShaderRef {
        ShaderRef::Path(ANIME_MATERIAL_SHADER_PATH.into())
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        let shader_defs: Vec<ShaderDefVal> = key
            .bind_group_data
            .shader_def_names()
            .map(|name| ShaderDefVal::Bool(name.into(), true))
            .collect();

        descriptor
            .vertex
            .shader_defs
            .extend(shader_defs.iter().cloned());
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader_defs.extend(shader_defs);
        }
        Ok(())
    }
}

/// Register the embedded WESL shader and the [`AnimeCharacterMaterial`] plugin.
///
/// The material plugin requires the asset infrastructure (`AssetPlugin` /
/// `AssetServer`), so it is skipped for headless `MinimalPlugins` smoke tests
/// that only need the library's ECS registration surface.
pub struct AnimeMaterialPlugin;

impl Plugin for AnimeMaterialPlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<AssetServer>() {
            return;
        }
        crate::register_embedded_shaders(app);
        app.add_plugins(MaterialPlugin::<AnimeCharacterMaterial>::default());
    }
}

/// Names of the shader-def constants that the material shader consumes.
pub fn expected_shader_def_names() -> impl Iterator<Item = &'static str> {
    SHADER_DEF_TABLE.iter().map(|(name, _)| *name)
}
