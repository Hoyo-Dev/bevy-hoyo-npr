use std::num::NonZeroU64;

use bevy::{
    asset::Handle,
    image::Image,
    math::{UVec4, Vec3, Vec4},
    pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin},
    prelude::*,
    render::{
        material_bind_groups::material_uses_bindless_resources,
        mesh::MeshVertexBufferLayoutRef,
        render_resource::{
            AsBindGroup, BindlessSlabResourceLimit, Face, RenderPipelineDescriptor, ShaderType,
            SpecializedMeshPipelineError,
        },
        renderer::RenderDevice,
        settings::WgpuFeatures,
    },
    shader::{ShaderDefVal, ShaderRef},
};

use crate::{AnimeAlphaMode, AnimeDayNight, AnimeFaceUniform, AnimeMaterialConfig, AnimePreset};

use super::key::{
    ANIME_BINDLESS_SHADER_DEF, AnimeMaterialKey, BINDLESS_SAMPLER_ELEMENT_FACTOR,
    BINDLESS_TEXTURE_SLOTS, BindlessCapabilities, SHADER_DEF_TABLE, global_render_features,
};

/// Number of texture bindings declared by [`AnimeCharacterMaterial`].
pub const TEXTURE_SLOT_COUNT: usize = 6;
/// Number of sampler bindings declared by [`AnimeCharacterMaterial`].
pub const SAMPLER_SLOT_COUNT: usize = 6;
/// Logical embedded asset path of the material WESL shader.
pub const ANIME_MATERIAL_SHADER_PATH: &str = "embedded://bevy_hoyo_npr/shaders/anime_material.wesl";

/// Decode one sRGB-encoded channel in `[0, 1]` to Linear RGB.
///
/// Uses the standard piecewise sRGB transfer function
/// (`c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055)^2.4`). Inputs are clamped
/// to `[0, 1]` first so out-of-range or non-finite values stay safe.
pub fn srgb_to_linear_channel(channel: f32) -> f32 {
    let c = if channel.is_finite() {
        channel.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Decode an sRGB-encoded RGB triple to Linear RGB.
pub fn srgb_to_linear_rgb(rgb: [f32; 3]) -> [f32; 3] {
    [
        srgb_to_linear_channel(rgb[0]),
        srgb_to_linear_channel(rgb[1]),
        srgb_to_linear_channel(rgb[2]),
    ]
}

/// Multiply every Linear RGB palette entry by a uniform `darken` factor
/// (e.g. `0.72` to approximate Blender's outline ambient/lit darkening).
///
/// Non-finite `darken` values fall back to `1.0`. Negative factors clamp to 0.
pub fn outline_palette_darken(palette: [[f32; 3]; 5], darken: f32) -> [[f32; 3]; 5] {
    let factor = if darken.is_finite() {
        darken.max(0.0)
    } else {
        1.0
    };
    palette.map(|color| [color[0] * factor, color[1] * factor, color[2] * factor])
}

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
    /// Runtime day/night weight in `.x` (mirrored from [`AnimeDayNight`] by
    /// `sync_day_night_weight`); `.y` and `.z` stay zero.
    pub reserved: [f32; 3],
    /// Analytic hair highlight exponent (`config.hair_shininess`, `<= 0.0`
    /// falls back to `16.0` in the shader).
    pub hair_shininess: f32,
    /// Linear RGB `Face` day shadow tint plus `.w` enable flag (`1.0` when
    /// `config.face_shadow_day_tint` is `Some`, else `0.0`).
    pub face_shadow_day: [f32; 4],
    /// Linear RGB `Face` night shadow tint plus `.w` enable flag (`1.0` when
    /// `config.face_shadow_night_tint` is `Some`, else `0.0`).
    pub face_shadow_night: [f32; 4],
    /// Alpha-mask cutoff (`config.alpha_mode == Mask(c)`); defaults to `0.5`.
    pub alpha_cutoff: f32,
    /// Material alpha multiplier applied to `base_color.a` in Mask/Blend.
    pub alpha_multiplier: f32,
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
    hair_shininess: f32,
    face_shadow_day: Vec4,
    face_shadow_night: Vec4,
    alpha_cutoff: f32,
    alpha_multiplier: f32,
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
            hair_shininess: self.hair_shininess,
            face_shadow_day: Vec4::from_array(self.face_shadow_day),
            face_shadow_night: Vec4::from_array(self.face_shadow_night),
            alpha_cutoff: self.alpha_cutoff,
            alpha_multiplier: self.alpha_multiplier,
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
            hair_shininess: gpu.hair_shininess,
            face_shadow_day: gpu.face_shadow_day.to_array(),
            face_shadow_night: gpu.face_shadow_night.to_array(),
            alpha_cutoff: gpu.alpha_cutoff,
            alpha_multiplier: gpu.alpha_multiplier,
        }
    }
}

// The frozen Rust field types use arrays (`[u32; 4]` / `[f32; 4]` / `[f32; 3]`)
// which map to WGSL `vec4<u32>` / `vec4<f32>` / `vec3<f32>` in the shader.
// Encoding/decoding is delegated to `AnimeMaterialUniformGpu` so the uniform
// layout satisfies WGSL's 16-byte stride rule for uniform buffers.
impl bevy::render::render_resource::ShaderType for AnimeMaterialUniform {
    type ExtraMetadata = bevy::render::render_resource::encase::private::StructMetadata<14>;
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
        let pack_tint = |tint: Option<[f32; 3]>| match tint {
            Some(rgb) => [rgb[0], rgb[1], rgb[2], 1.0],
            None => [1.0, 1.0, 1.0, 0.0],
        };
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
            // `.x` day/night weight (synced at runtime), `.y` Blend alpha
            // pass-through flag (`1.0` only for AnimeAlphaMode::Blend).
            reserved: [
                0.0,
                if matches!(config.alpha_mode, AnimeAlphaMode::Blend) {
                    1.0
                } else {
                    0.0
                },
                0.0,
            ],
            hair_shininess: if config.hair_shininess.is_finite() && config.hair_shininess > 0.0 {
                config.hair_shininess
            } else {
                16.0
            },
            face_shadow_day: pack_tint(config.face_shadow_day_tint),
            face_shadow_night: pack_tint(config.face_shadow_night_tint),
            alpha_cutoff: config.alpha_mode.cutoff(),
            alpha_multiplier: if config.alpha_multiplier.is_finite() {
                config.alpha_multiplier
            } else {
                1.0
            },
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
///
/// # `HairSpec` channel semantics and Blender mapping
///
/// `packed_map_b` (`PackedMapBRole::HairSpec`) stores `R` = primary lobe mask
/// (neutral `1.0`), `G` = tangent shift (neutral `0.5`, shader uses `G - 0.5`)
/// and `B` = secondary lobe mask (neutral `0.5`). Overall strength is
/// `specular_color.rgb * specular_intensity * LightMap.r`; width is
/// `config.hair_shininess`. Blender PrimoToon mapping: `SP Color` →
/// `config.specular_color` (sRGB → Linear if needed), `SP Multiplier × MT
/// Specular Scale` → `config.specular_intensity`, `SP Shininess` →
/// `config.hair_shininess` (default `16.0`, Blender `5.4` for the wide soft
/// band), `HairSpec.R = 1.0` / `G = 0.5` / `B = 0.5` for the neutral channel
/// payload.
///
/// # Outline palette color space
///
/// `outline_palette` is **Linear RGB** and is written straight to the linear
/// render target by `anime_outline.wesl` (no runtime conversion or darkening).
/// Blender outline swatches are sRGB display values: use
/// [`Self::with_outline_palette_srgb`] for a pure sRGB → Linear decode, or
/// [`Self::with_outline_palette_srgb_scaled`] to also apply a lighting
/// darkening factor (e.g. `0.72`). The conversion happens once on the CPU at
/// construction time, so there is no extra uniform or binding.
///
/// Bevy 0.20 bindless adaptation (PERF-01): the two uniforms are declared at
/// struct level with `#[data]` so `#[bindless]` can promote them to data buffer
/// arrays at bindings 10 (`AnimeMaterialUniform`) and 11 (`AnimeFaceUniform`),
/// while the non-bindless layout keeps the frozen `@binding(0)` and
/// `@binding(13)`. `#[data]` (the same attribute StandardMaterial uses) is
/// required so Bevy updates the bindless data buffer in place; raw `#[uniform]`
/// arrays are reallocated every frame and do not stay coherent across multiple
/// materials in one slab. The bindless index table at binding 0 covers the 14
/// frozen entries (0..14).
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
#[bind_group_data(AnimeMaterialKey)]
#[data(0, AnimeMaterialUniform, binding_array(10))]
#[data(13, AnimeFaceUniform, binding_array(11))]
#[bindless(index_table(range(0..14)))]
pub struct AnimeCharacterMaterial {
    pub uniform: AnimeMaterialUniform,
    /// Independent facial lighting uniform at binding 13 (MAT-06). It does
    /// not consume any of the six texture or sampler slots (1..=12).
    pub face_uniform: AnimeFaceUniform,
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
    /// Render both triangle faces (`true` maps to `cull_mode = None`, `false`
    /// keeps the default single-sided `Some(Face::Back)` culling). glTF
    /// conversion copies the source material's `doubleSided` flag here.
    pub double_sided: bool,
    /// Optional per-material five-zone Genshin outline palette override in
    /// **Linear RGB** (passed through to the shader unchanged). Use
    /// [`AnimeCharacterMaterial::with_outline_palette`] for Linear values, or
    /// [`AnimeCharacterMaterial::with_outline_palette_srgb`] /
    /// [`AnimeCharacterMaterial::with_outline_palette_srgb_scaled`] to convert
    /// Blender sRGB swatches on the CPU at construction time.
    pub outline_palette: Option<[[f32; 3]; 5]>,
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
            global_render_features(),
            false,
        );
        let uniform = AnimeMaterialUniform::from_config(&config, key.bits());
        Self {
            uniform,
            face_uniform: AnimeFaceUniform::default(),
            base_color,
            normal,
            packed_map_a,
            packed_map_b,
            ramp_lut,
            matcap_array,
            preset,
            config,
            double_sided: false,
            outline_palette: None,
        }
    }

    /// Set whether this material renders both faces.
    pub fn with_double_sided(mut self, double_sided: bool) -> Self {
        self.double_sided = double_sided;
        self
    }

    /// Set the alpha handling mode (`Opaque`, `Mask(cutoff)`, or `Blend`).
    ///
    /// Updates `config.alpha_mode` and rebuilds the uniform payload so the
    /// shader cutoff/multiplier and blend flag stay in sync.
    pub fn with_alpha_mode(mut self, alpha_mode: AnimeAlphaMode) -> Self {
        self.config.alpha_mode = alpha_mode;
        self.uniform = AnimeMaterialUniform::from_config(&self.config, self.key().bits());
        self
    }

    /// Set the material-level alpha multiplier applied to `base_color.a` in
    /// `Mask` and `Blend` modes.
    pub fn with_alpha_multiplier(mut self, alpha_multiplier: f32) -> Self {
        self.config.alpha_multiplier = alpha_multiplier;
        self.uniform = AnimeMaterialUniform::from_config(&self.config, self.key().bits());
        self
    }

    /// Set a single fixed Linear RGB outline color for both presets.
    ///
    /// Internally sets `outline_palette = Some([linear_rgb; 5])`; in
    /// `ZzzHybridPbr` this bypasses the dynamic HSV darkening and outputs the
    /// exact fixed color, while `None` keeps the existing dynamic formula.
    pub fn with_outline_color(mut self, linear_rgb: [f32; 3]) -> Self {
        self.outline_palette = Some([linear_rgb; 5]);
        self
    }

    /// Set an optional per-material Genshin five-zone outline palette
    /// override in **Linear RGB**. `None` keeps the built-in
    /// [`crate::GENSHIN_OUTLINE_PALETTE`]. Values are passed straight to the
    /// shader without conversion; if your palette comes from an sRGB UI or
    /// Blender color picker, use [`Self::with_outline_palette_srgb`] or
    /// [`Self::with_outline_palette_srgb_scaled`] instead.
    pub fn with_outline_palette(mut self, palette: Option<[[f32; 3]; 5]>) -> Self {
        self.outline_palette = palette;
        self
    }

    /// Set the Genshin outline palette from **sRGB** values, decoding each
    /// entry to Linear RGB on the CPU at construction time.
    ///
    /// Use this for Blender outline swatch values; the shader still writes the
    /// stored Linear palette directly with no runtime darkening. Combine with
    /// [`Self::with_outline_palette_srgb_scaled`] for a lighting darken factor.
    pub fn with_outline_palette_srgb(self, palette: [[f32; 3]; 5]) -> Self {
        self.with_outline_palette(Some(palette.map(srgb_to_linear_rgb)))
    }

    /// Set the Genshin outline palette from **sRGB** values, decoding each
    /// entry to Linear RGB and multiplying by `darken` (e.g. `0.72` to
    /// approximate Blender's outline ambient/lit darkening).
    pub fn with_outline_palette_srgb_scaled(mut self, palette: [[f32; 3]; 5], darken: f32) -> Self {
        let linear = outline_palette_darken(palette.map(srgb_to_linear_rgb), darken);
        self.outline_palette = Some(linear);
        self
    }

    /// Bind-group specialization key for this material.
    pub fn key(&self) -> AnimeMaterialKey {
        AnimeMaterialKey::from(self)
    }
}

impl From<&AnimeCharacterMaterial> for AnimeMaterialUniform {
    fn from(material: &AnimeCharacterMaterial) -> Self {
        material.uniform.clone()
    }
}

impl From<&AnimeCharacterMaterial> for AnimeFaceUniform {
    fn from(material: &AnimeCharacterMaterial) -> Self {
        material.face_uniform
    }
}

/// Number of texture bindings participating in bindless arrays.
pub const fn bindless_texture_slot_count() -> u32 {
    BINDLESS_TEXTURE_SLOTS
}

/// Number of sampler/binding-array elements counted by Bevy's derive for this
/// material (`6` texture bindings + `6` sampler bindings = `12`).
pub const fn bindless_sampler_element_factor() -> u32 {
    BINDLESS_SAMPLER_ELEMENT_FACTOR
}

/// WESL shader-def emitted by Bevy when bindless resources are enabled.
pub const fn bindless_shader_def() -> &'static str {
    ANIME_BINDLESS_SHADER_DEF
}

/// Bevy bindless slab resource-limit setting declared by this material.
pub fn anime_material_bindless_slot_count() -> Option<BindlessSlabResourceLimit> {
    <AnimeCharacterMaterial as AsBindGroup>::bindless_slot_count()
}

/// Whether the current device exposes the features required by the derived
/// bindless support check for [`AnimeCharacterMaterial`].
pub fn anime_material_bindless_supported(render_device: &RenderDevice) -> bool {
    <AnimeCharacterMaterial as AsBindGroup>::bindless_supported(render_device)
}

/// Whether Bevy actually selects the bindless path for
/// [`AnimeCharacterMaterial`] on this device.
pub fn anime_material_uses_bindless(render_device: &RenderDevice) -> bool {
    material_uses_bindless_resources::<AnimeCharacterMaterial>(render_device)
}

/// Snapshot the wgpu device capabilities that participate in bindless support.
pub fn bindless_capabilities_from_device(render_device: &RenderDevice) -> BindlessCapabilities {
    let features = render_device.features();
    let limits = render_device.limits();
    BindlessCapabilities {
        texture_binding_array: features.contains(WgpuFeatures::TEXTURE_BINDING_ARRAY),
        buffer_binding_array: features.contains(WgpuFeatures::BUFFER_BINDING_ARRAY),
        max_storage_buffers_per_shader_stage: limits.max_storage_buffers_per_shader_stage,
        max_binding_array_sampler_elements_per_shader_stage: limits
            .max_binding_array_sampler_elements_per_shader_stage,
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
            global_render_features(),
            material.double_sided,
        )
    }
}

fn shader_def_name(def: &ShaderDefVal) -> &str {
    match def {
        ShaderDefVal::Bool(name, _) | ShaderDefVal::Int(name, _) | ShaderDefVal::UInt(name, _) => {
            name.as_ref()
        }
    }
}

/// Static mapping from [`AnimeMaterialKey`] bits to WESL shader-def values.
///
/// Only the frozen same-name shader-def table participates; Bevy's mesh/skinning
/// defs are supplied by `MeshPipeline` and never live in the key.
fn key_shader_defs(key: AnimeMaterialKey) -> Vec<ShaderDefVal> {
    key.shader_def_names()
        .map(|name| ShaderDefVal::Bool(name.into(), true))
        .collect()
}

/// Resolve the pipeline cull mode from the material specialization key.
///
/// Single-sided materials keep the default `Some(Face::Back)`; double-sided
/// materials disable culling with `None`. The same `MaterialPipelineKey`
/// (which includes the bind-group data key) is used for main, prepass and
/// shadow pipelines.
fn anime_cull_mode(key: AnimeMaterialKey) -> Option<Face> {
    if key.contains(AnimeMaterialKey::DOUBLE_SIDED) {
        None
    } else {
        Some(Face::Back)
    }
}

fn push_missing_shader_defs(target: &mut Vec<ShaderDefVal>, defs: &[ShaderDefVal]) {
    for def in defs {
        let name = shader_def_name(def);
        if !target
            .iter()
            .any(|existing| shader_def_name(existing) == name)
        {
            target.push(def.clone());
        }
    }
}

impl Material for AnimeCharacterMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path(ANIME_MATERIAL_SHADER_PATH.into())
    }

    fn prepass_fragment_shader() -> ShaderRef {
        ShaderRef::Path(ANIME_MATERIAL_SHADER_PATH.into())
    }

    /// Map [`AnimeAlphaMode`] to Bevy's [`AlphaMode`]. Defaults to `Opaque`.
    fn alpha_mode(&self) -> AlphaMode {
        match self.config.alpha_mode {
            AnimeAlphaMode::Opaque => AlphaMode::Opaque,
            AnimeAlphaMode::Mask(_) => AlphaMode::Mask(self.config.alpha_mode.cutoff()),
            AnimeAlphaMode::Blend => AlphaMode::Blend,
        }
    }

    /// Depth/normal prepass uses the shared WESL file specialized with
    /// `PREPASS_PIPELINE`, so the prepass stays enabled for the material.
    fn enable_prepass() -> bool {
        true
    }

    /// Shadow-map views share the prepass vertex pipeline.
    fn enable_shadows() -> bool {
        true
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        let shader_defs = key_shader_defs(key.bind_group_data);
        push_missing_shader_defs(&mut descriptor.vertex.shader_defs, &shader_defs);
        if let Some(fragment) = descriptor.fragment.as_mut() {
            push_missing_shader_defs(&mut fragment.shader_defs, &shader_defs);
        }
        descriptor.primitive.cull_mode = anime_cull_mode(key.bind_group_data);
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
        app.init_resource::<AnimeDayNight>();
        app.add_systems(Update, sync_day_night_weight);
        app.add_plugins(MaterialPlugin::<AnimeCharacterMaterial>::default());
        // `AnimeCharacterPlugin` composes the rig-sync plugin through the
        // material plugin for now; `AnimeRigSyncPlugin` is safe to add again
        // once the composition root wires it directly.
        app.add_plugins(crate::AnimeRigSyncPlugin);
    }
}

/// Mirror the [`AnimeDayNight`] resource weight into each material uniform's
/// reserved slot so the Genshin Ramp day/night blend follows the resource.
///
/// The frozen `AnimeMaterialUniform` layout has no dedicated day/night field;
/// `reserved.x` carries the clamped runtime weight (default `0.0` keeps the
/// frozen default uniform byte-identical).
fn sync_day_night_weight(
    day_night: Res<AnimeDayNight>,
    mut materials: ResMut<Assets<AnimeCharacterMaterial>>,
) {
    let weight = day_night.clamped_weight();
    let ids: Vec<_> = materials.ids().collect();
    for id in ids {
        if let Some(mut material) = materials.get_mut(id)
            && material.uniform.reserved[0] != weight
        {
            material.uniform.reserved[0] = weight;
        }
    }
}

/// Names of the shader-def constants that the material shader consumes.
pub fn expected_shader_def_names() -> impl Iterator<Item = &'static str> {
    SHADER_DEF_TABLE.iter().map(|(name, _)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AnimeMaterialConfig, AnimeMaterialKind, AnimeOutlineWeightChannel, AnimePreset,
        AnimeTextureSlot, ChannelSwizzle, PackedMapBRole, SwizzleChannel,
    };
    use bevy::render::render_resource::ShaderType;

    fn sample_material(preset: AnimePreset, config: AnimeMaterialConfig) -> AnimeCharacterMaterial {
        AnimeCharacterMaterial::new(
            preset,
            config,
            Default::default(),
            Some(Default::default()),
            Some(Default::default()),
            Some(Default::default()),
            Default::default(),
            Some(Default::default()),
        )
    }

    #[test]
    fn uniform_from_config_packs_all_frozen_fields() {
        let config = AnimeMaterialConfig {
            swizzle_packed_map_a: ChannelSwizzle::new(
                SwizzleChannel::B,
                SwizzleChannel::G,
                SwizzleChannel::R,
                SwizzleChannel::One,
            ),
            swizzle_packed_map_b: ChannelSwizzle::new(
                SwizzleChannel::A,
                SwizzleChannel::Zero,
                SwizzleChannel::R,
                SwizzleChannel::G,
            ),
            packed_map_b_role: PackedMapBRole::Mix0,
            material_kind: AnimeMaterialKind::Hair,
            specular_color: [0.1, 0.2, 0.3],
            specular_intensity: 1.75,
            matcap_tint: [0.4, 0.5, 0.6],
            matcap_layers: 6,
            ramp_shadow_range: 0.35,
            hair_shininess: 5.4,
            face_shadow_day_tint: Some([0.9765, 0.8027, 0.8027]),
            face_shadow_night_tint: Some([0.9118, 0.7844, 0.7844]),
            ..Default::default()
        };
        let uniform = AnimeMaterialUniform::from_config(&config, 0x1AB);
        assert_eq!(uniform.material_kind, 2, "Hair encodes to 2");
        assert_eq!(uniform.flags, 0xAB, "flags keep only the low 8 key bits");
        assert_eq!(uniform.specular_color, [0.1, 0.2, 0.3, 1.75]);
        assert_eq!(uniform.matcap_tint, [0.4, 0.5, 0.6, 6.0]);
        assert_eq!(uniform.swizzle_packed_map_a, [2, 1, 0, 4]);
        assert_eq!(uniform.swizzle_packed_map_b, [3, 5, 0, 1]);
        assert_eq!(uniform.packed_map_b_role, 4, "Mix0 encodes to 4");
        assert_eq!(uniform.ramp_shadow_range, 0.35);
        assert_eq!(uniform.reserved, [0.0; 3]);
        assert_eq!(uniform.hair_shininess, 5.4);
        assert_eq!(
            uniform.face_shadow_day,
            [0.9765, 0.8027, 0.8027, 1.0],
            "day tint packs enabled flag into .w"
        );
        assert_eq!(
            uniform.face_shadow_night,
            [0.9118, 0.7844, 0.7844, 1.0],
            "night tint packs enabled flag into .w"
        );
        assert_eq!(uniform.alpha_cutoff, 0.5);
        assert_eq!(uniform.alpha_multiplier, 1.0);
    }

    #[test]
    fn alpha_mode_fields_pack_into_uniform_and_derive_key() {
        let opaque = sample_material(AnimePreset::ZzzHybridPbr, AnimeMaterialConfig::default());
        assert_eq!(opaque.alpha_mode(), AlphaMode::Opaque);
        assert!(!opaque.key().contains(AnimeMaterialKey::MAY_DISCARD));
        assert_eq!(opaque.uniform.alpha_cutoff, 0.5);
        assert_eq!(opaque.uniform.alpha_multiplier, 1.0);
        assert_eq!(opaque.uniform.reserved[1], 0.0);

        let mask = sample_material(
            AnimePreset::ZzzHybridPbr,
            AnimeMaterialConfig {
                alpha_mode: AnimeAlphaMode::Mask(0.35),
                alpha_multiplier: 0.4,
                ..Default::default()
            },
        );
        assert_eq!(mask.alpha_mode(), AlphaMode::Mask(0.35));
        assert!(mask.key().contains(AnimeMaterialKey::MAY_DISCARD));
        assert_eq!(mask.uniform.alpha_cutoff, 0.35);
        assert_eq!(mask.uniform.alpha_multiplier, 0.4);
        assert_eq!(mask.uniform.reserved[1], 0.0);

        let blend = opaque.clone().with_alpha_mode(AnimeAlphaMode::Blend);
        assert_eq!(blend.alpha_mode(), AlphaMode::Blend);
        assert!(!blend.key().contains(AnimeMaterialKey::MAY_DISCARD));
        assert_eq!(blend.uniform.reserved[1], 1.0);
        assert_eq!(blend.config.alpha_mode, AnimeAlphaMode::Blend);

        let scaled = blend
            .clone()
            .with_alpha_multiplier(0.35)
            .with_alpha_mode(AnimeAlphaMode::Mask(0.6));
        assert_eq!(scaled.alpha_mode(), AlphaMode::Mask(0.6));
        assert_eq!(scaled.uniform.alpha_cutoff, 0.6);
        assert_eq!(scaled.uniform.alpha_multiplier, 0.35);
        assert!(scaled.key().contains(AnimeMaterialKey::MAY_DISCARD));
        assert_eq!(scaled.uniform.flags, scaled.key().bits() & 0xFF);
    }

    #[test]
    fn hair_shininess_falls_back_to_default_when_non_positive_or_non_finite() {
        let config = AnimeMaterialConfig {
            hair_shininess: 0.0,
            ..Default::default()
        };
        assert_eq!(
            AnimeMaterialUniform::from_config(&config, 0).hair_shininess,
            16.0
        );
        let config = AnimeMaterialConfig {
            hair_shininess: -3.0,
            ..Default::default()
        };
        assert_eq!(
            AnimeMaterialUniform::from_config(&config, 0).hair_shininess,
            16.0
        );
        let config = AnimeMaterialConfig {
            hair_shininess: f32::NAN,
            ..Default::default()
        };
        assert_eq!(
            AnimeMaterialUniform::from_config(&config, 0).hair_shininess,
            16.0
        );
        let config = AnimeMaterialConfig {
            hair_shininess: 5.4,
            ..Default::default()
        };
        assert_eq!(
            AnimeMaterialUniform::from_config(&config, 0).hair_shininess,
            5.4
        );
    }

    #[test]
    fn face_shadow_tints_pack_disabled_flags_by_default() {
        let uniform = AnimeMaterialUniform::default();
        assert_eq!(uniform.face_shadow_day, [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(uniform.face_shadow_night, [1.0, 1.0, 1.0, 0.0]);
        let config = AnimeMaterialConfig {
            face_shadow_night_tint: Some([0.25, 0.5, 0.75]),
            ..Default::default()
        };
        let uniform = AnimeMaterialUniform::from_config(&config, 0);
        assert_eq!(uniform.face_shadow_day, [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(uniform.face_shadow_night, [0.25, 0.5, 0.75, 1.0]);
    }

    #[test]
    fn default_uniform_matches_default_config_and_key() {
        let uniform = AnimeMaterialUniform::default();
        let expected = AnimeMaterialUniform::from_config(
            &AnimeMaterialConfig::default(),
            AnimeMaterialKey::default().bits(),
        );
        assert_eq!(uniform, expected);
        assert_eq!(uniform.material_kind, 0);
        assert_eq!(uniform.flags, 0b0001);
        assert_eq!(uniform.specular_color, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(uniform.matcap_tint, [1.0, 1.0, 1.0, 4.0]);
        assert_eq!(uniform.swizzle_packed_map_a, [0, 1, 2, 3]);
        assert_eq!(uniform.swizzle_packed_map_b, [0, 1, 2, 3]);
        assert_eq!(uniform.packed_map_b_role, 0);
        assert_eq!(uniform.ramp_shadow_range, 0.5);
        assert_eq!(uniform.reserved, [0.0; 3]);
        assert_eq!(uniform.hair_shininess, 16.0);
        assert_eq!(uniform.face_shadow_day, [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(uniform.face_shadow_night, [1.0, 1.0, 1.0, 0.0]);
    }

    #[test]
    fn uniform_gpu_layout_round_trips_and_matches_wgsl_size() {
        let config = AnimeMaterialConfig {
            packed_map_b_role: PackedMapBRole::MetalMap,
            material_kind: AnimeMaterialKind::Metal,
            specular_color: [0.25, 0.5, 0.75],
            specular_intensity: 2.0,
            matcap_tint: [0.75, 0.5, 0.25],
            matcap_layers: 8,
            ramp_shadow_range: 0.4,
            ..Default::default()
        };
        let uniform = AnimeMaterialUniform::from_config(&config, 0b1010_0101);
        let gpu = uniform.to_gpu();
        assert_eq!(gpu.material_kind, 3);
        assert_eq!(gpu.flags, 0b1010_0101);
        assert_eq!(gpu.specular_color, Vec4::from_array(uniform.specular_color));
        assert_eq!(
            gpu.face_shadow_day,
            Vec4::from_array(uniform.face_shadow_day)
        );
        assert_eq!(
            gpu.face_shadow_night,
            Vec4::from_array(uniform.face_shadow_night)
        );
        assert_eq!(
            AnimeMaterialUniform::from_gpu(gpu),
            uniform,
            "GPU wire conversion must be lossless"
        );
        assert_eq!(uniform.size().get(), 160);
    }

    #[test]
    fn material_new_syncs_uniform_flags_with_derived_key() {
        let config = AnimeMaterialConfig {
            material_kind: AnimeMaterialKind::Face,
            packed_map_b_role: PackedMapBRole::FaceSdf,
            ..Default::default()
        };
        let material = sample_material(AnimePreset::ZzzHybridPbr, config);
        let key = AnimeMaterialKey::from(&material);
        assert_eq!(material.key(), key);
        assert_eq!(material.uniform.flags, key.bits() & 0xFF);
        assert!(key.contains(AnimeMaterialKey::HAS_NORMAL_MAP));
        assert!(key.contains(AnimeMaterialKey::HAS_MATCAP_ARRAY));
        assert!(key.contains(AnimeMaterialKey::FACE_SDF_ENABLED));
        assert_eq!(material.uniform.reserved, [0.0; 3]);
    }

    #[test]
    fn material_key_derivation_respects_slots_preset_and_render_features() {
        use super::super::key::{AnimeRenderFeatures, global_render_features};

        let config = AnimeMaterialConfig {
            material_kind: AnimeMaterialKind::Face,
            packed_map_b_role: PackedMapBRole::Auto,
            ..Default::default()
        };
        let genshin = sample_material(AnimePreset::GenshinClassic, config.clone());
        let key = AnimeMaterialKey::from(&genshin);
        assert!(key.contains(AnimeMaterialKey::GENSHIN_CLASSIC));
        assert!(!key.contains(AnimeMaterialKey::ZZZ_HYBRID_PBR));
        assert!(key.contains(AnimeMaterialKey::HAS_NORMAL_MAP));
        assert!(!key.contains(AnimeMaterialKey::HAS_MATCAP_ARRAY));
        assert!(key.contains(AnimeMaterialKey::FACE_SDF_ENABLED));
        let features = global_render_features();
        assert_eq!(
            key.contains(AnimeMaterialKey::DEPTH_EDGE_LIGHT_ENABLED),
            features.depth_edge_light
        );
        assert_eq!(
            key.contains(AnimeMaterialKey::HAIR_SHADOW_ENABLED),
            features.hair_shadow
        );
        assert_eq!(features, AnimeRenderFeatures::default());

        // Missing optional slots clear their feature bits.
        let minimal = AnimeCharacterMaterial::new(
            AnimePreset::GenshinClassic,
            config,
            Default::default(),
            None,
            None,
            None,
            Default::default(),
            None,
        );
        let minimal_key = AnimeMaterialKey::from(&minimal);
        assert!(!minimal_key.contains(AnimeMaterialKey::HAS_NORMAL_MAP));
        assert!(!minimal_key.contains(AnimeMaterialKey::HAS_MATCAP_ARRAY));
        assert!(!minimal_key.contains(AnimeMaterialKey::FACE_SDF_ENABLED));
    }

    #[test]
    fn material_key_derivation_for_zzz_mix0_and_matcap() {
        let config = AnimeMaterialConfig {
            material_kind: AnimeMaterialKind::Metal,
            packed_map_b_role: PackedMapBRole::Auto,
            ..Default::default()
        };
        let material = sample_material(AnimePreset::ZzzHybridPbr, config);
        let key = AnimeMaterialKey::from(&material);
        assert!(key.contains(AnimeMaterialKey::ZZZ_HYBRID_PBR));
        assert!(!key.contains(AnimeMaterialKey::GENSHIN_CLASSIC));
        assert!(key.contains(AnimeMaterialKey::HAS_NORMAL_MAP));
        assert!(key.contains(AnimeMaterialKey::HAS_MATCAP_ARRAY));
        assert!(
            !key.contains(AnimeMaterialKey::FACE_SDF_ENABLED),
            "ZZZ Metal resolves packed_map_b to Mix0"
        );
    }

    #[test]
    fn specialize_maps_every_key_bit_to_same_name_shader_def() {
        let genshin_all =
            AnimeMaterialKey::from_bits(0x2FD).expect("Genshin preset plus every feature bit");
        let zzz_all =
            AnimeMaterialKey::from_bits(0x2FE).expect("ZZZ preset plus every feature bit");
        let mut covered = Vec::new();
        for (key, defs) in [
            (genshin_all, key_shader_defs(genshin_all)),
            (zzz_all, key_shader_defs(zzz_all)),
        ] {
            let expected: Vec<(&str, AnimeMaterialKey)> = SHADER_DEF_TABLE
                .iter()
                .copied()
                .filter(|(_, bit)| key.contains(*bit))
                .collect();
            assert_eq!(defs.len(), expected.len());
            for (def, (name, _)) in defs.iter().zip(expected) {
                match def {
                    ShaderDefVal::Bool(def_name, enabled) => {
                        assert_eq!(def_name.as_ref(), name);
                        assert!(*enabled);
                    }
                    other => panic!("expected Bool shader def, got {other:?}"),
                }
            }
            covered.extend(key.shader_def_names());
        }
        assert_eq!(covered.len(), 16);
        for (index, (name, _)) in SHADER_DEF_TABLE.iter().enumerate() {
            let expected = if index < 2 { 1 } else { 2 };
            assert_cnt(
                &covered,
                name,
                expected,
                "preset keys cover every shader def",
            );
        }

        let prepass = key_shader_defs(AnimeMaterialKey::ZZZ_HYBRID_PBR.with_prepass());
        assert_eq!(
            prepass.iter().map(shader_def_name).collect::<Vec<_>>(),
            vec!["PRESET_ZZZ", "PREPASS_PIPELINE"]
        );

        // Bevy's PrepassPipeline already injects PREPASS_PIPELINE as a string
        // shader-def, so specialize must not duplicate it.
        let mut target = vec![ShaderDefVal::Bool("PREPASS_PIPELINE".into(), true)];
        push_missing_shader_defs(&mut target, &prepass);
        assert_eq!(
            target
                .iter()
                .filter(|def| shader_def_name(def) == "PREPASS_PIPELINE")
                .count(),
            1
        );
        assert!(
            target
                .iter()
                .any(|def| shader_def_name(def) == "PRESET_ZZZ")
        );
    }

    fn assert_cnt(items: &[&'static str], needle: &str, expected: usize, context: &str) {
        assert_eq!(
            items.iter().filter(|item| **item == needle).count(),
            expected,
            "{context}: {needle}"
        );
    }

    #[test]
    fn double_sided_material_sets_cull_mode_and_key_bit() {
        let single = sample_material(AnimePreset::GenshinClassic, AnimeMaterialConfig::default());
        assert!(!single.double_sided);
        assert_eq!(anime_cull_mode(single.key()), Some(Face::Back));
        assert!(!single.key().contains(AnimeMaterialKey::DOUBLE_SIDED));
        assert!(single.outline_palette.is_none());

        let double = single.clone().with_double_sided(true);
        assert!(double.double_sided);
        assert_eq!(anime_cull_mode(double.key()), None);
        assert!(double.key().contains(AnimeMaterialKey::DOUBLE_SIDED));
        assert_eq!(
            double.uniform.flags, single.uniform.flags,
            "DOUBLE_SIDED lives above the low-byte uniform flags"
        );
        let palette = [[0.1, 0.2, 0.3]; 5];
        let with_palette = double.clone().with_outline_palette(Some(palette));
        assert_eq!(with_palette.outline_palette, Some(palette));
        assert_eq!(with_palette.key(), double.key());
    }

    #[test]
    fn outline_palette_srgb_helpers_decode_and_scale_on_cpu() {
        // Standard sRGB endpoints and mid-gray.
        assert_eq!(srgb_to_linear_channel(0.0), 0.0);
        assert_eq!(srgb_to_linear_channel(1.0), 1.0);
        assert!((srgb_to_linear_channel(0.5) - 0.21404114).abs() < 1e-5);
        // Linear segment below 0.04045 stays proportional.
        assert!((srgb_to_linear_channel(0.02) - 0.02 / 12.92).abs() < 1e-7);
        // Clamping/non-finite safety.
        assert_eq!(srgb_to_linear_channel(-1.0), 0.0);
        assert_eq!(srgb_to_linear_channel(f32::NAN), 0.0);
        assert_eq!(
            srgb_to_linear_rgb([0.5956, 0.3153, 0.3153]),
            [
                srgb_to_linear_channel(0.5956),
                srgb_to_linear_channel(0.3153),
                srgb_to_linear_channel(0.3153),
            ]
        );
        assert_eq!(
            outline_palette_darken([[1.0, 0.5, 0.25]; 5], 0.72),
            [[0.72, 0.36, 0.18]; 5]
        );
        assert_eq!(
            outline_palette_darken([[1.0, 0.5, 0.25]; 5], f32::NAN),
            [[1.0, 0.5, 0.25]; 5]
        );

        let srgb = [0.5956_f32, 0.3153, 0.3153];
        let material = sample_material(AnimePreset::GenshinClassic, AnimeMaterialConfig::default())
            .with_outline_palette_srgb([srgb; 5]);
        let expected = srgb_to_linear_rgb(srgb);
        assert_eq!(material.outline_palette, Some([expected; 5]));
        assert_eq!(material.key(), material.key());

        let scaled = sample_material(AnimePreset::GenshinClassic, AnimeMaterialConfig::default())
            .with_outline_palette_srgb_scaled([srgb; 5], 0.72);
        let expected_scaled = [expected[0] * 0.72, expected[1] * 0.72, expected[2] * 0.72];
        assert_eq!(scaled.outline_palette, Some([expected_scaled; 5]));
        assert!(
            expected_scaled[0] < expected[0],
            "darken factor must reduce linear palette brightness"
        );
    }

    #[test]
    fn material_shader_refs_and_pipeline_controls_are_frozen() {
        assert!(matches!(
            AnimeCharacterMaterial::fragment_shader(),
            ShaderRef::Path(path) if path.to_string() == ANIME_MATERIAL_SHADER_PATH
        ));
        assert!(matches!(
            AnimeCharacterMaterial::prepass_fragment_shader(),
            ShaderRef::Path(path) if path.to_string() == ANIME_MATERIAL_SHADER_PATH
        ));
        let material = sample_material(AnimePreset::GenshinClassic, AnimeMaterialConfig::default());
        assert_eq!(material.alpha_mode(), AlphaMode::Opaque);
        assert!(AnimeCharacterMaterial::enable_prepass());
        assert!(AnimeCharacterMaterial::enable_shadows());
        assert_eq!(TEXTURE_SLOT_COUNT, 6);
        assert_eq!(SAMPLER_SLOT_COUNT, 6);
        assert_eq!(AnimeTextureSlot::ALL.len(), 6);
        assert_eq!(
            AnimeOutlineWeightChannel::parse("Auto"),
            Some(AnimeOutlineWeightChannel::Auto)
        );
    }
}
