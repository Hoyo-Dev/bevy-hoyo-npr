use bevy::prelude::*;

use crate::preset::AnimePreset;

/// A single channel source used by [`ChannelSwizzle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect)]
#[reflect(Clone)]
pub enum SwizzleChannel {
    R,
    G,
    B,
    A,
    One,
    Zero,
}

impl SwizzleChannel {
    /// Canonical string form used by manifest/extras and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::R => "R",
            Self::G => "G",
            Self::B => "B",
            Self::A => "A",
            Self::One => "One",
            Self::Zero => "Zero",
        }
    }

    /// Parse the canonical string form (case-sensitive).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "R" => Some(Self::R),
            "G" => Some(Self::G),
            "B" => Some(Self::B),
            "A" => Some(Self::A),
            "One" => Some(Self::One),
            "Zero" => Some(Self::Zero),
            _ => None,
        }
    }
}

/// Channel remapping applied to `packed_map_a` / `packed_map_b` after sampling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect)]
#[reflect(Clone)]
pub struct ChannelSwizzle {
    pub r: SwizzleChannel,
    pub g: SwizzleChannel,
    pub b: SwizzleChannel,
    pub a: SwizzleChannel,
}

impl ChannelSwizzle {
    /// Identity channel mapping (`R, G, B, A`).
    pub const IDENTITY: Self = Self::new(
        SwizzleChannel::R,
        SwizzleChannel::G,
        SwizzleChannel::B,
        SwizzleChannel::A,
    );

    /// Construct a channel swizzle from its four channel selectors.
    pub const fn new(
        r: SwizzleChannel,
        g: SwizzleChannel,
        b: SwizzleChannel,
        a: SwizzleChannel,
    ) -> Self {
        Self { r, g, b, a }
    }

    /// CPU reference implementation of the channel remapping.
    pub fn apply(&self, texel: [f32; 4]) -> [f32; 4] {
        fn pick(channel: SwizzleChannel, texel: [f32; 4]) -> f32 {
            match channel {
                SwizzleChannel::R => texel[0],
                SwizzleChannel::G => texel[1],
                SwizzleChannel::B => texel[2],
                SwizzleChannel::A => texel[3],
                SwizzleChannel::One => 1.0,
                SwizzleChannel::Zero => 0.0,
            }
        }

        [
            pick(self.r, texel),
            pick(self.g, texel),
            pick(self.b, texel),
            pick(self.a, texel),
        ]
    }

    /// Parse a four-channel swizzle from canonical channel strings.
    pub fn parse_channels(r: &str, g: &str, b: &str, a: &str) -> Option<Self> {
        Some(Self::new(
            SwizzleChannel::parse(r)?,
            SwizzleChannel::parse(g)?,
            SwizzleChannel::parse(b)?,
            SwizzleChannel::parse(a)?,
        ))
    }

    /// Canonical channel strings in `(r, g, b, a)` order.
    pub const fn channel_strs(self) -> [&'static str; 4] {
        [
            self.r.as_str(),
            self.g.as_str(),
            self.b.as_str(),
            self.a.as_str(),
        ]
    }

    /// Encode the swizzle as four `u32` values for [`crate::AnimeMaterialUniform`].
    pub const fn to_uniform(self) -> [u32; 4] {
        [
            encode_swizzle_channel(self.r),
            encode_swizzle_channel(self.g),
            encode_swizzle_channel(self.b),
            encode_swizzle_channel(self.a),
        ]
    }
}

impl Default for ChannelSwizzle {
    fn default() -> Self {
        Self::IDENTITY
    }
}

const fn encode_swizzle_channel(channel: SwizzleChannel) -> u32 {
    match channel {
        SwizzleChannel::R => 0,
        SwizzleChannel::G => 1,
        SwizzleChannel::B => 2,
        SwizzleChannel::A => 3,
        SwizzleChannel::One => 4,
        SwizzleChannel::Zero => 5,
    }
}

/// Semantic role of the `packed_map_b` slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
#[reflect(Clone)]
pub enum PackedMapBRole {
    #[default]
    Auto,
    FaceSdf,
    MetalMap,
    HairSpec,
    Mix0,
    Unused,
}

impl PackedMapBRole {
    /// Resolve `Auto` according to the preset and material kind matrix.
    pub const fn resolve(self, preset: AnimePreset, kind: AnimeMaterialKind) -> Self {
        match self {
            Self::Auto => match (preset, kind) {
                (AnimePreset::GenshinClassic, AnimeMaterialKind::Face) => Self::FaceSdf,
                (AnimePreset::GenshinClassic, AnimeMaterialKind::Hair) => Self::HairSpec,
                (AnimePreset::GenshinClassic, AnimeMaterialKind::Metal) => Self::MetalMap,
                (AnimePreset::GenshinClassic, AnimeMaterialKind::Body) => Self::Unused,
                (AnimePreset::ZzzHybridPbr, AnimeMaterialKind::Face) => Self::FaceSdf,
                (
                    AnimePreset::ZzzHybridPbr,
                    AnimeMaterialKind::Body | AnimeMaterialKind::Hair | AnimeMaterialKind::Metal,
                ) => Self::Mix0,
            },
            explicit => explicit,
        }
    }

    /// Whether `self` is valid for the given preset and material kind.
    ///
    /// `Auto` always resolves to the canonical role for the pair. Explicit
    /// roles must match that canonical role, otherwise the asset diagnostics
    /// layer reports `UnsupportedSlotRole` (see `docs/asset_spec.md` §2.2).
    pub const fn is_compatible(self, preset: AnimePreset, kind: AnimeMaterialKind) -> bool {
        match self {
            Self::Auto => true,
            explicit => explicit.code() == Self::Auto.resolve(preset, kind).code(),
        }
    }

    /// Canonical string form used by manifest/extras and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::FaceSdf => "FaceSdf",
            Self::MetalMap => "MetalMap",
            Self::HairSpec => "HairSpec",
            Self::Mix0 => "Mix0",
            Self::Unused => "Unused",
        }
    }

    /// Parse the canonical string form (case-sensitive).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Auto" => Some(Self::Auto),
            "FaceSdf" => Some(Self::FaceSdf),
            "MetalMap" => Some(Self::MetalMap),
            "HairSpec" => Some(Self::HairSpec),
            "Mix0" => Some(Self::Mix0),
            "Unused" => Some(Self::Unused),
            _ => None,
        }
    }

    /// Stable numeric encoding stored in [`crate::AnimeMaterialUniform`].
    pub const fn code(self) -> u32 {
        match self {
            Self::Auto => 0,
            Self::FaceSdf => 1,
            Self::MetalMap => 2,
            Self::HairSpec => 3,
            Self::Mix0 => 4,
            Self::Unused => 5,
        }
    }
}

/// Body part / material category used by shading and slot resolution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
#[reflect(Clone)]
pub enum AnimeMaterialKind {
    #[default]
    Body,
    Face,
    Hair,
    Metal,
}

impl AnimeMaterialKind {
    /// Canonical string form used by manifest/extras and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Body => "Body",
            Self::Face => "Face",
            Self::Hair => "Hair",
            Self::Metal => "Metal",
        }
    }

    /// Parse the canonical string form (case-sensitive).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Body" => Some(Self::Body),
            "Face" => Some(Self::Face),
            "Hair" => Some(Self::Hair),
            "Metal" => Some(Self::Metal),
            _ => None,
        }
    }

    /// Stable numeric encoding stored in [`crate::AnimeMaterialUniform`].
    pub const fn code(self) -> u32 {
        match self {
            Self::Body => 0,
            Self::Face => 1,
            Self::Hair => 2,
            Self::Metal => 3,
        }
    }
}

/// Texture slot identifier matching the six-slot material layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect)]
#[reflect(Clone)]
pub enum AnimeTextureSlot {
    BaseColor,
    Normal,
    PackedMapA,
    PackedMapB,
    RampLut,
    MatcapArray,
}

impl AnimeTextureSlot {
    /// Canonical string form used by manifest/extras and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BaseColor => "BaseColor",
            Self::Normal => "Normal",
            Self::PackedMapA => "PackedMapA",
            Self::PackedMapB => "PackedMapB",
            Self::RampLut => "RampLut",
            Self::MatcapArray => "MatcapArray",
        }
    }

    /// Parse the canonical string form (case-sensitive).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "BaseColor" => Some(Self::BaseColor),
            "Normal" => Some(Self::Normal),
            "PackedMapA" => Some(Self::PackedMapA),
            "PackedMapB" => Some(Self::PackedMapB),
            "RampLut" => Some(Self::RampLut),
            "MatcapArray" => Some(Self::MatcapArray),
            _ => None,
        }
    }

    /// All six slots in binding order (texture bindings 1, 3, 5, 7, 9, 11).
    pub const ALL: [Self; 6] = [
        Self::BaseColor,
        Self::Normal,
        Self::PackedMapA,
        Self::PackedMapB,
        Self::RampLut,
        Self::MatcapArray,
    ];
}

/// Alpha handling mode for [`AnimeCharacterMaterial`](crate::AnimeCharacterMaterial).
///
/// `Opaque` (default) keeps the historical `AlphaMode::Opaque` / alpha `1.0`
/// behavior pixel-identical. `Mask(cutoff)` enables `MAY_DISCARD` and discards
/// fragments whose `base_color.a * alpha_multiplier < cutoff` in both prepass
/// and main pass. `Blend` keeps the material in the transparent queue and
/// outputs `base_color.a * alpha_multiplier` as fragment alpha.
#[derive(Clone, Copy, Debug, Default, PartialEq, Reflect)]
#[reflect(Clone)]
pub enum AnimeAlphaMode {
    #[default]
    Opaque,
    Mask(f32),
    Blend,
}

impl AnimeAlphaMode {
    /// Default alpha cutoff used by [`Self::Mask`] and glTF `alphaCutoff`.
    pub const DEFAULT_CUTOFF: f32 = 0.5;

    /// Canonical string form (`"Opaque"`, `"Mask"`, or `"Blend"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Opaque => "Opaque",
            Self::Mask(_) => "Mask",
            Self::Blend => "Blend",
        }
    }

    /// Parse a canonical alpha mode string; `"Mask"` uses
    /// [`Self::DEFAULT_CUTOFF`].
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Opaque" => Some(Self::Opaque),
            "Mask" => Some(Self::Mask(Self::DEFAULT_CUTOFF)),
            "Blend" => Some(Self::Blend),
            _ => None,
        }
    }

    /// Effective cutoff (only meaningful for [`Self::Mask`]; defaults to
    /// [`Self::DEFAULT_CUTOFF`] for other modes).
    pub fn cutoff(self) -> f32 {
        match self {
            Self::Mask(cutoff) if cutoff.is_finite() => cutoff,
            _ => Self::DEFAULT_CUTOFF,
        }
    }

    /// Whether this mode enables the `MAY_DISCARD` shader branch.
    pub const fn uses_mask_discard(self) -> bool {
        matches!(self, Self::Mask(_))
    }
}

/// Outline vertex-color weight channel selector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
#[reflect(Clone)]
pub enum AnimeOutlineWeightChannel {
    #[default]
    Auto,
    VertexColorAlpha,
    VertexColorRed,
}

impl AnimeOutlineWeightChannel {
    /// Canonical string form used by manifest/extras and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::VertexColorAlpha => "VertexColorAlpha",
            Self::VertexColorRed => "VertexColorRed",
        }
    }

    /// Parse the canonical string form (case-sensitive).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Auto" => Some(Self::Auto),
            "VertexColorAlpha" => Some(Self::VertexColorAlpha),
            "VertexColorRed" => Some(Self::VertexColorRed),
            _ => None,
        }
    }
}

/// Material configuration shared by both presets.
///
/// # Colors and color space
///
/// All RGB fields (`specular_color`, `matcap_tint`, `face_shadow_day_tint`,
/// `face_shadow_night_tint`) are **Linear RGB**, matching the rest of Bevy.
/// Blender/UI color pickers usually display sRGB-encoded values; convert them
/// with [`crate::srgb_to_linear_rgb`] before assigning them here (the outline
/// palette has dedicated `with_outline_palette_srgb*` helpers on
/// [`crate::AnimeCharacterMaterial`]).
///
/// # Genshin `HairSpec` (`packed_map_b`, role `HairSpec`)
///
/// The sampled `HairSpec` texel is interpreted after `swizzle_packed_map_b`:
///
/// - `R` = primary hair-highlight lobe mask (`[0, 1]`, neutral `1.0` = fully on;
///   `0.0` disables the primary lobe). It is **not** an overall highlight
///   multiplier.
/// - `G` = tangent shift (`[0, 1]`, neutral `0.5`; the shader uses `G - 0.5`).
/// - `B` = secondary (anisotropic) lobe mask (`[0, 1]`, neutral `0.5`;
///   `0.0` disables the secondary lobe).
/// - `A` = reserved (`1.0`).
///
/// Overall highlight strength is `specular_color.rgb * specular_intensity *
/// LightMap.r`; highlight width is controlled by [`Self::hair_shininess`].
///
/// ## Blender PrimoToon → `bevy_hoyo_npr` mapping
///
/// | Blender parameter | `bevy_hoyo_npr` |
/// | --- | --- |
/// | `SP Color` | [`Self::specular_color`] (convert sRGB → Linear if the panel value is sRGB) |
/// | `SP Multiplier × MT Specular Scale` | [`Self::specular_intensity`] |
/// | `SP Shininess` | [`Self::hair_shininess`] (default `16.0`; `5.4` reproduces the Blender soft wide band) |
/// | `HairSpec.R` | `1.0` = primary lobe fully enabled |
/// | `HairSpec.G` | `0.5` = zero tangent shift |
/// | `HairSpec.B` | `0.5` = secondary lobe neutral / enabled as authored |
///
/// # Face independent shadow tint
///
/// [`Self::face_shadow_day_tint`] / [`Self::face_shadow_night_tint`] are
/// optional Linear RGB shadow colors for `Face` materials. `None` (default)
/// keeps the existing `ramp_lut` sampling path pixel-identical. When either
/// tint is set, the `Face` diffuse ramp color is replaced by a soft tint
/// factor interpolated between `[1, 1, 1]` and the day/night-blended
/// `shadow_tint` using the FaceSDF shadow factor (existing FaceSDF threshold,
/// edge softening and external-shadow floor logic stay intact).
#[derive(Clone, Debug, PartialEq, Reflect)]
#[reflect(Clone)]
pub struct AnimeMaterialConfig {
    pub swizzle_packed_map_a: ChannelSwizzle,
    pub swizzle_packed_map_b: ChannelSwizzle,
    pub packed_map_b_role: PackedMapBRole,
    pub material_kind: AnimeMaterialKind,
    /// Linear RGB specular tint (`SP Color` in Blender terms).
    pub specular_color: [f32; 3],
    /// Overall specular multiplier (`SP Multiplier × MT Specular Scale`).
    pub specular_intensity: f32,
    pub matcap_tint: [f32; 3],
    pub matcap_layers: u32,
    pub ramp_shadow_range: f32,
    /// Analytic hair highlight exponent (`SP Shininess`). Default `16.0` keeps
    /// the existing behavior pixel-identical. Values `<= 0.0` (or non-finite)
    /// fall back to `16.0`; values below `1.0` are clamped to `1.0` by the
    /// highlight formula. `5.4` matches the Blender soft wide hair band.
    pub hair_shininess: f32,
    /// Optional Linear RGB `Face` day-side shadow tint (Blender
    /// `Warm Shadow Color`, e.g. `[0.9765, 0.8027, 0.8027]`). Default `None`
    /// keeps the `ramp_lut` Face path unchanged.
    pub face_shadow_day_tint: Option<[f32; 3]>,
    /// Optional Linear RGB `Face` night-side shadow tint (Blender
    /// `Cold Shadow Color`, e.g. `[0.9118, 0.7844, 0.7844]`). Default `None`
    /// keeps the `ramp_lut` Face path unchanged.
    pub face_shadow_night_tint: Option<[f32; 3]>,
    /// Fragment alpha handling mode. Default [`AnimeAlphaMode::Opaque`] keeps
    /// existing materials pixel-identical.
    pub alpha_mode: AnimeAlphaMode,
    /// Material-level alpha multiplier applied to `base_color.a` for `Mask`
    /// and `Blend` modes (default `1.0`). Values `<= 0` or non-finite fall back
    /// to `1.0` in the uniform.
    pub alpha_multiplier: f32,
}

impl AnimeMaterialConfig {
    /// Resolve [`Self::packed_map_b_role`] for `preset` and [`Self::material_kind`].
    pub const fn resolved_packed_map_b_role(&self, preset: AnimePreset) -> PackedMapBRole {
        self.packed_map_b_role.resolve(preset, self.material_kind)
    }

    /// Whether `packed_map_b_role` is compatible with `preset`.
    pub const fn has_compatible_packed_map_b_role(&self, preset: AnimePreset) -> bool {
        self.packed_map_b_role
            .is_compatible(preset, self.material_kind)
    }
}

impl Default for AnimeMaterialConfig {
    fn default() -> Self {
        Self {
            swizzle_packed_map_a: ChannelSwizzle::IDENTITY,
            swizzle_packed_map_b: ChannelSwizzle::IDENTITY,
            packed_map_b_role: PackedMapBRole::Auto,
            material_kind: AnimeMaterialKind::Body,
            specular_color: [1.0, 1.0, 1.0],
            specular_intensity: 1.0,
            matcap_tint: [1.0, 1.0, 1.0],
            matcap_layers: 4,
            ramp_shadow_range: 0.5,
            hair_shininess: 16.0,
            face_shadow_day_tint: None,
            face_shadow_night_tint: None,
            alpha_mode: AnimeAlphaMode::Opaque,
            alpha_multiplier: 1.0,
        }
    }
}

/// Day/night Ramp blend weight resource.
///
/// `weight = 0.0` selects the day Ramp rows (0..=4), `weight = 1.0` selects
/// the night rows (5..=9). The value is clamped to `[0, 1]` before sampling
/// (see `docs/architecture.md` §4).
///
/// # Scope in `ZzzHybridPbr`
///
/// The ZZZ `256×25` 5×5 Ramp atlas contains only a single set of curve rows;
/// it has no independent night rows. In `ZzzHybridPbr`, `AnimeDayNight`
/// therefore drives the optional `Face` `face_shadow_day_tint` /
/// `face_shadow_night_tint` interpolation (and the face external shadow tint),
/// while `Body`/`Hair`/`Metal` shading is intentionally unaffected. Global
/// night grading for ZZZ should be applied through `LogcLutPass` or by
/// switching/swapping the Ramp LUT texture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Reflect, Resource)]
#[reflect(Clone, Resource)]
pub struct AnimeDayNight {
    /// Blend weight; out-of-range values clamp to `[0, 1]` at sampling time.
    pub weight: f32,
}

impl AnimeDayNight {
    /// Weight clamped to `[0, 1]` for Ramp day/night interpolation.
    pub fn clamped_weight(self) -> f32 {
        self.weight.clamp(0.0, 1.0)
    }
}

/// Camera-side default preset for the anime renderer (`docs/architecture.md` §4 / §6.1).
///
/// Attach to a `Camera3d` entity together with [`crate::AnimeCameraPresetPlugin`]
/// to apply the default `Msaa::Off` / `Tonemapping::Linear` / prepass camera
/// convention. Each boolean is intersected with the active
/// [`AnimeQualityPreset`]; it can only disable features, never enable them
/// beyond the quality grade.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Clone, Default, PartialEq)]
pub struct AnimeCameraPreset {
    pub enable_depth_edge_light: bool,
    pub enable_hair_shadow: bool,
    pub enable_eyebrow_overlay: bool,
    pub enable_outline: bool,
    pub enable_contact_shadows: bool,
    pub enable_character_posm: bool,
    pub enable_logc_lut: bool,
    pub logc_lut: Option<Handle<Image>>,
}

impl Default for AnimeCameraPreset {
    fn default() -> Self {
        Self {
            enable_depth_edge_light: true,
            enable_hair_shadow: true,
            enable_eyebrow_overlay: true,
            enable_outline: true,
            enable_contact_shadows: true,
            enable_character_posm: true,
            enable_logc_lut: true,
            logc_lut: None,
        }
    }
}

/// Resolved feature matrix for one quality grade (`docs/architecture.md` §6.2).
///
/// Each field corresponds one-to-one with a row of the three-tier matrix.
/// [`AnimeQualityPreset::features`] returns the full grade capability matrix;
/// [`AnimeQualityFeatures::effective_with`] intersects the camera-side
/// [`AnimeCameraPreset`] booleans (which may only disable features, never
/// enable them beyond the grade).
#[derive(Reflect, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[reflect(Clone)]
pub struct AnimeQualityFeatures {
    /// Camera MSAA is forced to `Msaa::Off`.
    pub msaa_off: bool,
    /// Camera tonemapping is forced to `Tonemapping::Linear`.
    pub tonemapping_linear: bool,
    /// `DepthPrepass` is mounted.
    pub depth_prepass: bool,
    /// `NormalPrepass` is mounted.
    pub normal_prepass: bool,
    /// Screen-space depth edge light inside the main material.
    pub depth_edge_light: bool,
    /// `HairMaskPass` (`R8Unorm`) runs.
    pub hair_mask_pass: bool,
    /// Screen-space bang shadow is sampled in the main material.
    pub screen_space_hair_shadow: bool,
    /// `AnimeHairShadowProxy` multiply-blend proxy pass runs when proxy meshes exist.
    pub hair_shadow_proxy: bool,
    /// Independent depth-stencil `EyebrowOverlayPass` runs.
    pub eyebrow_overlay: bool,
    /// Bevy `ContactShadows` and light contact shadows are active.
    pub contact_shadows: bool,
    /// Optional `CharacterCloseupShadowPlugin` (POSM) close-up shadow path.
    pub character_posm: bool,
    /// `LogcLutPass` post-process runs when a LUT handle is provided.
    pub logc_lut: bool,
    /// `AnimeOutlinePhase` is active.
    pub outline: bool,
    /// Outline uses the full FOV/depth-equal-width path (`WebLow` keeps only
    /// the basic outline with fixed vertex weights).
    pub outline_full_fov: bool,
    /// `matcap_array` / `HAS_MATCAP_ARRAY` is enabled (`WebLow` falls back to
    /// the neutral MatCap `[1, 1, 1]`).
    pub matcap_array: bool,
    /// Bevy bindless material resources are allowed (device capability checks
    /// still apply; `WebLow` always uses the non-bindless CPU path).
    pub bindless: bool,
    /// Main material dual-preset shading (`GenshinClassic` + `ZzzHybridPbr`).
    pub dual_preset: bool,
}

impl AnimeQualityFeatures {
    /// Intersect the grade matrix with a camera preset.
    ///
    /// Camera booleans can only further disable features; a `false` switch is
    /// never re-enabled by the quality grade. `enable_hair_shadow` is the
    /// master switch for the screen-space mask and `AnimeHairShadowProxy`
    /// proxy pass, so `MobileMedium` keeps the proxy path enabled while its
    /// screen-space mask stays off. Camera-agnostic rows (`Msaa::Off`,
    /// `Tonemapping::Linear`, prepasses, `matcap_array`, bindless and dual
    /// presets) are left at the grade capability value.
    ///
    /// The LogC LUT row reflects only the quality/camera switches here; the
    /// runtime pass additionally requires a `Some(logc_lut)` handle (see
    /// `logc_lut_plan`).
    pub fn effective_with(self, camera: &AnimeCameraPreset) -> Self {
        Self {
            depth_edge_light: self.depth_edge_light && camera.enable_depth_edge_light,
            hair_mask_pass: self.hair_mask_pass && camera.enable_hair_shadow,
            screen_space_hair_shadow: self.screen_space_hair_shadow && camera.enable_hair_shadow,
            hair_shadow_proxy: self.hair_shadow_proxy && camera.enable_hair_shadow,
            eyebrow_overlay: self.eyebrow_overlay && camera.enable_eyebrow_overlay,
            contact_shadows: self.contact_shadows && camera.enable_contact_shadows,
            character_posm: self.character_posm && camera.enable_character_posm,
            logc_lut: self.logc_lut && camera.enable_logc_lut,
            outline: self.outline && camera.enable_outline,
            outline_full_fov: self.outline_full_fov && camera.enable_outline,
            ..self
        }
    }
}

/// Three-tier quality grade (`docs/architecture.md` §4 / §6.2).
///
/// Inserted as a global [`Resource`] by [`crate::AnimeCameraPresetPlugin`]
/// (default `PcHigh`); a per-camera component of the same type overrides the
/// global resource.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[reflect(Component, Resource, Clone, Default)]
pub enum AnimeQualityPreset {
    #[default]
    PcHigh,
    MobileMedium,
    WebLow,
}

// Bevy 0.20's `#[derive(Resource)]` attaches an `IsResource` required component
// whose hook enforces resource singleton uniqueness (removing a second value
// inserted on another entity). The frozen contract needs `AnimeQualityPreset`
// both as the global default resource and as a per-camera override component,
// so the `Resource` marker is implemented manually and
// `AnimeCameraPresetPlugin` owns the singleton resource entity + cache marker.
impl Resource for AnimeQualityPreset {}

impl AnimeQualityPreset {
    /// Canonical string form used by manifest/extras and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PcHigh => "PcHigh",
            Self::MobileMedium => "MobileMedium",
            Self::WebLow => "WebLow",
        }
    }

    /// Parse the canonical string form (case-sensitive).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "PcHigh" => Some(Self::PcHigh),
            "MobileMedium" => Some(Self::MobileMedium),
            "WebLow" => Some(Self::WebLow),
            _ => None,
        }
    }

    /// Resolve the complete three-tier feature matrix (§6.2).
    pub const fn features(self) -> AnimeQualityFeatures {
        match self {
            Self::PcHigh => AnimeQualityFeatures {
                msaa_off: true,
                tonemapping_linear: true,
                depth_prepass: true,
                normal_prepass: true,
                depth_edge_light: true,
                hair_mask_pass: true,
                screen_space_hair_shadow: true,
                hair_shadow_proxy: true,
                eyebrow_overlay: true,
                contact_shadows: true,
                character_posm: true,
                logc_lut: true,
                outline: true,
                outline_full_fov: true,
                matcap_array: true,
                bindless: true,
                dual_preset: true,
            },
            Self::MobileMedium => AnimeQualityFeatures {
                msaa_off: true,
                tonemapping_linear: true,
                depth_prepass: true,
                normal_prepass: true,
                depth_edge_light: true,
                hair_mask_pass: false,
                screen_space_hair_shadow: false,
                hair_shadow_proxy: true,
                eyebrow_overlay: false,
                contact_shadows: true,
                character_posm: false,
                logc_lut: true,
                outline: true,
                outline_full_fov: true,
                matcap_array: true,
                bindless: true,
                dual_preset: true,
            },
            Self::WebLow => AnimeQualityFeatures {
                msaa_off: true,
                tonemapping_linear: true,
                depth_prepass: false,
                normal_prepass: false,
                depth_edge_light: false,
                hair_mask_pass: false,
                screen_space_hair_shadow: false,
                hair_shadow_proxy: false,
                eyebrow_overlay: false,
                contact_shadows: false,
                character_posm: false,
                logc_lut: false,
                outline: true,
                outline_full_fov: false,
                matcap_array: false,
                bindless: false,
                dual_preset: true,
            },
        }
    }

    /// Effective features after intersecting with a camera-side preset.
    pub fn effective_with(self, camera: &AnimeCameraPreset) -> AnimeQualityFeatures {
        self.features().effective_with(camera)
    }

    /// Whether the quality grade mounts `DepthPrepass` / `NormalPrepass`.
    pub const fn supports_prepass(self) -> bool {
        let features = self.features();
        features.depth_prepass && features.normal_prepass
    }

    /// Whether the screen-space depth edge light is available at this grade.
    pub const fn supports_depth_edge_light(self) -> bool {
        self.features().depth_edge_light
    }

    /// Whether the screen-space `HairMaskPass` / hair shadow mask is
    /// available at this grade.
    pub const fn supports_hair_shadow(self) -> bool {
        self.features().screen_space_hair_shadow
    }

    /// Whether the screen-space `HairMaskPass` (`R8Unorm`) is available.
    pub const fn supports_hair_mask_pass(self) -> bool {
        self.features().hair_mask_pass
    }

    /// Whether the `AnimeHairShadowProxy` multiply-blend proxy pass is
    /// available at this grade.
    pub const fn supports_hair_shadow_proxy(self) -> bool {
        self.features().hair_shadow_proxy
    }

    /// Whether `EyebrowOverlayPass` is available at this grade.
    pub const fn supports_eyebrow_overlay(self) -> bool {
        self.features().eyebrow_overlay
    }

    /// Whether the outline phase is available at this grade.
    pub const fn supports_outline(self) -> bool {
        self.features().outline
    }

    /// Whether the full FOV/depth-equal-width outline path is available
    /// (`WebLow` keeps only the basic outline with fixed vertex weights).
    pub const fn supports_full_outline(self) -> bool {
        self.features().outline_full_fov
    }

    /// Whether `ContactShadows` is available at this grade.
    pub const fn supports_contact_shadows(self) -> bool {
        self.features().contact_shadows
    }

    /// Whether the close-up POSM shadow plugin is available at this grade.
    pub const fn supports_character_posm(self) -> bool {
        self.features().character_posm
    }

    /// Whether the LogC LUT post-process pass is available at this grade.
    pub const fn supports_logc_lut(self) -> bool {
        self.features().logc_lut
    }

    /// Whether `matcap_array` / `HAS_MATCAP_ARRAY` is available at this grade.
    pub const fn supports_matcap_array(self) -> bool {
        self.features().matcap_array
    }

    /// Whether the bindless material path is allowed at this grade.
    pub const fn supports_bindless(self) -> bool {
        self.features().bindless
    }

    /// Whether the dual-preset main material is available at this grade.
    pub const fn supports_dual_preset(self) -> bool {
        self.features().dual_preset
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use bevy::reflect::{PartialReflect, ReflectRef};

    use super::*;

    fn all_swizzle_channels() -> [SwizzleChannel; 6] {
        [
            SwizzleChannel::R,
            SwizzleChannel::G,
            SwizzleChannel::B,
            SwizzleChannel::A,
            SwizzleChannel::One,
            SwizzleChannel::Zero,
        ]
    }

    #[test]
    fn swizzle_apply_supports_constants() {
        let swizzle = ChannelSwizzle::new(
            SwizzleChannel::B,
            SwizzleChannel::One,
            SwizzleChannel::Zero,
            SwizzleChannel::A,
        );
        assert_eq!(swizzle.apply([0.1, 0.2, 0.3, 0.4]), [0.3, 1.0, 0.0, 0.4]);
        assert_eq!(
            ChannelSwizzle::IDENTITY.apply([1.0, 2.0, 3.0, 4.0]),
            [1.0, 2.0, 3.0, 4.0]
        );
    }

    #[test]
    fn swizzle_apply_covers_permutation_and_uniform_encoding() {
        let swapped = ChannelSwizzle::new(
            SwizzleChannel::B,
            SwizzleChannel::G,
            SwizzleChannel::R,
            SwizzleChannel::A,
        );
        assert_eq!(
            swapped.apply([0.25, 0.5, 0.75, 1.0]),
            [0.75, 0.5, 0.25, 1.0]
        );
        assert_eq!(swapped.to_uniform(), [2, 1, 0, 3]);

        let special = ChannelSwizzle::new(
            SwizzleChannel::A,
            SwizzleChannel::Zero,
            SwizzleChannel::One,
            SwizzleChannel::G,
        );
        assert_eq!(special.apply([0.1, 0.2, 0.3, 0.4]), [0.4, 0.0, 1.0, 0.2]);
        assert_eq!(special.to_uniform(), [3, 5, 4, 1]);
        assert_eq!(ChannelSwizzle::IDENTITY.to_uniform(), [0, 1, 2, 3]);
    }

    #[test]
    fn swizzle_channels_round_trip_through_canonical_strings() {
        for channel in all_swizzle_channels() {
            assert_eq!(SwizzleChannel::parse(channel.as_str()), Some(channel));
        }
        assert_eq!(
            ChannelSwizzle::parse_channels("B", "G", "R", "A"),
            Some(ChannelSwizzle::new(
                SwizzleChannel::B,
                SwizzleChannel::G,
                SwizzleChannel::R,
                SwizzleChannel::A
            ))
        );
        assert_eq!(
            ChannelSwizzle::parse_channels("R", "G", "B", "A")
                .unwrap()
                .channel_strs(),
            ["R", "G", "B", "A"]
        );
        for invalid in ["", "r", "red", "One ", "0", "Zeroish"] {
            assert_eq!(SwizzleChannel::parse(invalid), None);
        }
        assert_eq!(ChannelSwizzle::parse_channels("R", "G", "B", "Nope"), None);
    }

    #[test]
    fn auto_packed_map_b_role_resolution_matrix() {
        use AnimeMaterialKind::{Body, Face, Hair, Metal};
        use AnimePreset::{GenshinClassic, ZzzHybridPbr};

        let matrix = [
            (GenshinClassic, Body, PackedMapBRole::Unused),
            (GenshinClassic, Face, PackedMapBRole::FaceSdf),
            (GenshinClassic, Hair, PackedMapBRole::HairSpec),
            (GenshinClassic, Metal, PackedMapBRole::MetalMap),
            (ZzzHybridPbr, Face, PackedMapBRole::FaceSdf),
            (ZzzHybridPbr, Body, PackedMapBRole::Mix0),
            (ZzzHybridPbr, Hair, PackedMapBRole::Mix0),
            (ZzzHybridPbr, Metal, PackedMapBRole::Mix0),
        ];
        for (preset, kind, expected) in matrix {
            assert_eq!(
                PackedMapBRole::Auto.resolve(preset, kind),
                expected,
                "Auto resolution failed for {preset:?}/{kind:?}"
            );
            for explicit in [
                PackedMapBRole::FaceSdf,
                PackedMapBRole::MetalMap,
                PackedMapBRole::HairSpec,
                PackedMapBRole::Mix0,
                PackedMapBRole::Unused,
            ] {
                assert_eq!(explicit.resolve(preset, kind), explicit);
            }
        }
    }

    #[test]
    fn incompatible_explicit_packed_map_b_roles_are_detected() {
        use AnimeMaterialKind::{Body, Face, Hair, Metal};
        use AnimePreset::{GenshinClassic, ZzzHybridPbr};

        for preset in [GenshinClassic, ZzzHybridPbr] {
            for kind in [Body, Face, Hair, Metal] {
                assert!(PackedMapBRole::Auto.is_compatible(preset, kind));
                assert!(
                    PackedMapBRole::Auto
                        .resolve(preset, kind)
                        .is_compatible(preset, kind)
                );
            }
        }

        // GenshinClassic canonical roles.
        assert!(PackedMapBRole::Unused.is_compatible(GenshinClassic, Body));
        assert!(PackedMapBRole::FaceSdf.is_compatible(GenshinClassic, Face));
        assert!(PackedMapBRole::HairSpec.is_compatible(GenshinClassic, Hair));
        assert!(PackedMapBRole::MetalMap.is_compatible(GenshinClassic, Metal));
        assert!(!PackedMapBRole::Mix0.is_compatible(GenshinClassic, Body));
        assert!(!PackedMapBRole::Mix0.is_compatible(GenshinClassic, Face));
        assert!(!PackedMapBRole::FaceSdf.is_compatible(GenshinClassic, Body));
        assert!(!PackedMapBRole::MetalMap.is_compatible(GenshinClassic, Hair));

        // ZzzHybridPbr canonical roles.
        assert!(PackedMapBRole::Mix0.is_compatible(ZzzHybridPbr, Body));
        assert!(PackedMapBRole::Mix0.is_compatible(ZzzHybridPbr, Hair));
        assert!(PackedMapBRole::Mix0.is_compatible(ZzzHybridPbr, Metal));
        assert!(PackedMapBRole::FaceSdf.is_compatible(ZzzHybridPbr, Face));
        assert!(!PackedMapBRole::MetalMap.is_compatible(ZzzHybridPbr, Metal));
        assert!(!PackedMapBRole::HairSpec.is_compatible(ZzzHybridPbr, Hair));
        assert!(!PackedMapBRole::Unused.is_compatible(ZzzHybridPbr, Body));
        assert!(!PackedMapBRole::Mix0.is_compatible(ZzzHybridPbr, Face));
    }

    #[test]
    fn config_compatibility_helpers_use_resolved_role() {
        let genshin_mix0 = AnimeMaterialConfig {
            material_kind: AnimeMaterialKind::Body,
            packed_map_b_role: PackedMapBRole::Mix0,
            ..Default::default()
        };
        assert!(!genshin_mix0.has_compatible_packed_map_b_role(AnimePreset::GenshinClassic));
        assert_eq!(
            genshin_mix0.resolved_packed_map_b_role(AnimePreset::GenshinClassic),
            PackedMapBRole::Mix0
        );
        assert!(
            genshin_mix0.resolved_packed_map_b_role(AnimePreset::ZzzHybridPbr)
                == PackedMapBRole::Mix0
        );

        let auto_face = AnimeMaterialConfig {
            material_kind: AnimeMaterialKind::Face,
            ..Default::default()
        };
        assert!(auto_face.has_compatible_packed_map_b_role(AnimePreset::GenshinClassic));
        assert_eq!(
            auto_face.resolved_packed_map_b_role(AnimePreset::GenshinClassic),
            PackedMapBRole::FaceSdf
        );
        assert_eq!(
            auto_face.resolved_packed_map_b_role(AnimePreset::ZzzHybridPbr),
            PackedMapBRole::FaceSdf
        );
    }

    #[test]
    fn enum_string_round_trips_and_rejects_invalid_values() {
        for role in [
            PackedMapBRole::Auto,
            PackedMapBRole::FaceSdf,
            PackedMapBRole::MetalMap,
            PackedMapBRole::HairSpec,
            PackedMapBRole::Mix0,
            PackedMapBRole::Unused,
        ] {
            assert_eq!(PackedMapBRole::parse(role.as_str()), Some(role));
        }
        assert_eq!(PackedMapBRole::parse("FaceSDF"), None);

        for kind in [
            AnimeMaterialKind::Body,
            AnimeMaterialKind::Face,
            AnimeMaterialKind::Hair,
            AnimeMaterialKind::Metal,
        ] {
            assert_eq!(AnimeMaterialKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(AnimeMaterialKind::parse("body"), None);

        for channel in [
            AnimeOutlineWeightChannel::Auto,
            AnimeOutlineWeightChannel::VertexColorAlpha,
            AnimeOutlineWeightChannel::VertexColorRed,
        ] {
            assert_eq!(
                AnimeOutlineWeightChannel::parse(channel.as_str()),
                Some(channel)
            );
        }
        assert_eq!(AnimeOutlineWeightChannel::parse("VertexColorGreen"), None);

        let slots: HashSet<&'static str> = AnimeTextureSlot::ALL
            .iter()
            .map(|slot| slot.as_str())
            .collect();
        assert_eq!(
            slots,
            HashSet::from([
                "BaseColor",
                "Normal",
                "PackedMapA",
                "PackedMapB",
                "RampLut",
                "MatcapArray"
            ])
        );
        for slot in AnimeTextureSlot::ALL {
            assert_eq!(AnimeTextureSlot::parse(slot.as_str()), Some(slot));
        }
        assert_eq!(AnimeTextureSlot::parse("MatCapArray"), None);
    }

    #[test]
    fn config_default_values_are_frozen() {
        let config = AnimeMaterialConfig::default();
        assert_eq!(config.swizzle_packed_map_a, ChannelSwizzle::IDENTITY);
        assert_eq!(config.swizzle_packed_map_b, ChannelSwizzle::IDENTITY);
        assert_eq!(config.packed_map_b_role, PackedMapBRole::Auto);
        assert_eq!(config.material_kind, AnimeMaterialKind::Body);
        assert_eq!(config.specular_color, [1.0, 1.0, 1.0]);
        assert_eq!(config.specular_intensity, 1.0);
        assert_eq!(config.matcap_tint, [1.0, 1.0, 1.0]);
        assert_eq!(config.matcap_layers, 4);
        assert_eq!(config.ramp_shadow_range, 0.5);
        assert_eq!(config.hair_shininess, 16.0);
        assert_eq!(config.face_shadow_day_tint, None);
        assert_eq!(config.face_shadow_night_tint, None);
        assert_eq!(config.alpha_mode, AnimeAlphaMode::Opaque);
        assert_eq!(config.alpha_multiplier, 1.0);
    }

    #[test]
    fn anime_alpha_mode_helpers_and_strings() {
        assert_eq!(AnimeAlphaMode::default(), AnimeAlphaMode::Opaque);
        assert_eq!(
            AnimeAlphaMode::parse("Opaque"),
            Some(AnimeAlphaMode::Opaque)
        );
        assert_eq!(AnimeAlphaMode::parse("Blend"), Some(AnimeAlphaMode::Blend));
        assert_eq!(
            AnimeAlphaMode::parse("Mask"),
            Some(AnimeAlphaMode::Mask(0.5))
        );
        assert_eq!(AnimeAlphaMode::parse("mask"), None);
        assert_eq!(AnimeAlphaMode::Opaque.as_str(), "Opaque");
        assert_eq!(AnimeAlphaMode::Mask(0.3).as_str(), "Mask");
        assert_eq!(AnimeAlphaMode::Blend.as_str(), "Blend");
        assert!(AnimeAlphaMode::Mask(0.3).uses_mask_discard());
        assert!(!AnimeAlphaMode::Opaque.uses_mask_discard());
        assert!(!AnimeAlphaMode::Blend.uses_mask_discard());
        assert_eq!(AnimeAlphaMode::Mask(0.3).cutoff(), 0.3);
        assert_eq!(
            AnimeAlphaMode::Mask(f32::NAN).cutoff(),
            AnimeAlphaMode::DEFAULT_CUTOFF
        );
    }

    /// Deterministic zero-dependency encoding used to verify that every
    /// `AnimeMaterialConfig` field round-trips losslessly through the frozen
    /// canonical enum strings (the serde derives land with the milestone
    /// dependency integration, since `serde` is not a direct dependency yet).
    fn encode_config(config: &AnimeMaterialConfig) -> String {
        let swizzle_a = config.swizzle_packed_map_a.channel_strs().join(",");
        let swizzle_b = config.swizzle_packed_map_b.channel_strs().join(",");
        let encode_opt_rgb = |rgb: Option<[f32; 3]>| match rgb {
            Some(rgb) => format!(
                "{},{},{}",
                rgb[0].to_bits(),
                rgb[1].to_bits(),
                rgb[2].to_bits()
            ),
            None => "none".to_string(),
        };
        let encode_alpha_mode = match config.alpha_mode {
            AnimeAlphaMode::Opaque => "Opaque".to_string(),
            AnimeAlphaMode::Blend => "Blend".to_string(),
            AnimeAlphaMode::Mask(cutoff) => format!("Mask:{}", cutoff.to_bits()),
        };
        format!(
            "{swizzle_a};{swizzle_b};{};{};{},{},{};{};{},{},{};{};{};{};{};{};{};{}",
            config.packed_map_b_role.as_str(),
            config.material_kind.as_str(),
            config.specular_color[0].to_bits(),
            config.specular_color[1].to_bits(),
            config.specular_color[2].to_bits(),
            config.specular_intensity.to_bits(),
            config.matcap_tint[0].to_bits(),
            config.matcap_tint[1].to_bits(),
            config.matcap_tint[2].to_bits(),
            config.matcap_layers,
            config.ramp_shadow_range.to_bits(),
            config.hair_shininess.to_bits(),
            encode_opt_rgb(config.face_shadow_day_tint),
            encode_opt_rgb(config.face_shadow_night_tint),
            encode_alpha_mode,
            config.alpha_multiplier.to_bits(),
        )
    }

    fn decode_config(encoded: &str) -> AnimeMaterialConfig {
        fn decode_f32(bits: &str) -> f32 {
            f32::from_bits(bits.parse::<u32>().expect("f32 bit pattern"))
        }

        let parts: Vec<&str> = encoded.split(';').collect();
        assert_eq!(parts.len(), 14);
        let swizzle = |value: &str| {
            let channels: Vec<&str> = value.split(',').collect();
            assert_eq!(channels.len(), 4);
            ChannelSwizzle::parse_channels(channels[0], channels[1], channels[2], channels[3])
                .expect("valid swizzle channels")
        };
        let rgb = |value: &str| {
            let components: Vec<&str> = value.split(',').collect();
            assert_eq!(components.len(), 3);
            [
                decode_f32(components[0]),
                decode_f32(components[1]),
                decode_f32(components[2]),
            ]
        };
        let opt_rgb = |value: &str| {
            if value == "none" {
                None
            } else {
                Some(rgb(value))
            }
        };
        AnimeMaterialConfig {
            swizzle_packed_map_a: swizzle(parts[0]),
            swizzle_packed_map_b: swizzle(parts[1]),
            packed_map_b_role: PackedMapBRole::parse(parts[2]).expect("valid role"),
            material_kind: AnimeMaterialKind::parse(parts[3]).expect("valid kind"),
            specular_color: rgb(parts[4]),
            specular_intensity: decode_f32(parts[5]),
            matcap_tint: rgb(parts[6]),
            matcap_layers: parts[7].parse::<u32>().expect("u32 layers"),
            ramp_shadow_range: decode_f32(parts[8]),
            hair_shininess: decode_f32(parts[9]),
            face_shadow_day_tint: opt_rgb(parts[10]),
            face_shadow_night_tint: opt_rgb(parts[11]),
            alpha_mode: if let Some(bits) = parts[12].strip_prefix("Mask:") {
                AnimeAlphaMode::Mask(decode_f32(bits))
            } else {
                AnimeAlphaMode::parse(parts[12]).expect("valid alpha mode")
            },
            alpha_multiplier: decode_f32(parts[13]),
        }
    }

    #[test]
    fn config_fields_and_defaults_round_trip_without_external_dependencies() {
        let default_config = AnimeMaterialConfig::default();
        let decoded_default = decode_config(&encode_config(&default_config));
        assert_eq!(decoded_default, default_config);

        let custom = AnimeMaterialConfig {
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
            specular_color: [0.1, 0.25, 0.75],
            specular_intensity: 1.75,
            matcap_tint: [0.5, 0.6, 0.7],
            matcap_layers: 6,
            ramp_shadow_range: 0.35,
            hair_shininess: 5.4,
            face_shadow_day_tint: Some([0.9765, 0.8027, 0.8027]),
            face_shadow_night_tint: Some([0.9118, 0.7844, 0.7844]),
            alpha_mode: AnimeAlphaMode::Mask(0.35),
            alpha_multiplier: 0.35,
        };
        let encoded = encode_config(&custom);
        let decoded = decode_config(&encoded);
        assert_eq!(decoded, custom);
    }

    #[test]
    fn config_reflect_field_names_and_clone_round_trip() {
        let config = AnimeMaterialConfig {
            packed_map_b_role: PackedMapBRole::HairSpec,
            material_kind: AnimeMaterialKind::Hair,
            matcap_layers: 7,
            ramp_shadow_range: 0.4,
            ..Default::default()
        };
        let reflected: &dyn PartialReflect = &config;
        let ReflectRef::Struct(struct_ref) = reflected.reflect_ref() else {
            panic!("AnimeMaterialConfig must reflect as a struct");
        };
        let names: Vec<&str> = struct_ref.iter_fields().map(|(name, _)| name).collect();
        assert_eq!(
            names,
            vec![
                "swizzle_packed_map_a",
                "swizzle_packed_map_b",
                "packed_map_b_role",
                "material_kind",
                "specular_color",
                "specular_intensity",
                "matcap_tint",
                "matcap_layers",
                "ramp_shadow_range",
                "hair_shininess",
                "face_shadow_day_tint",
                "face_shadow_night_tint",
                "alpha_mode",
                "alpha_multiplier",
            ]
        );
        assert_eq!(struct_ref.field_len(), 14);

        let cloned: AnimeMaterialConfig = reflected
            .reflect_clone()
            .expect("Reflect clone must succeed")
            .take::<AnimeMaterialConfig>()
            .expect("Reflect clone must round-trip AnimeMaterialConfig");
        assert_eq!(cloned, config);
    }
}
