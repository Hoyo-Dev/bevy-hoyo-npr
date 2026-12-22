# Bevy 0.20 texture `.meta` templates (`MAT-07`)

These three RON templates are `ImageLoaderSettings` sidecars for Bevy 0.20
(loader `bevy_image::image_loader::ImageLoader`, `meta_format_version: "1.0"`).
Copy the relevant template next to a texture as `<file>.png.meta` (for example
`base_color.png` + `base_color.png.meta`). They implement the hard settings
from `docs/asset_spec.md` §4 and §5; the runtime validators in
[`src/assets/diagnostics.rs`](../../src/assets/diagnostics.rs) check the loaded
`Image` descriptor produced from them.

All templates are deterministic, self-authored RON text under the repository's
`MIT OR Apache-2.0` license.

## Quick selection table

| Template | Use for slots / files | `is_srgb` | `mipmap_filter` | `lod_max_clamp` | `address_mode_u/v/w` | `expand_grayscale` | `texture_format` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `template_a_strict_linear.png.meta` | `packed_map_b` (`FaceSDF`), `ramp_lut`, `matcap_array` layers | `false` | `Nearest` | `0.0` | `ClampToEdge` | `false` for `FaceSDF`; see note for Ramp/MatCap | `None` |
| `template_b_linear.png.meta` | `normal`, `packed_map_a` (ILM / Mix1), `packed_map_b` (`MetalMap` / `HairSpec` / `Mix0`) | `false` | `Linear` | `32.0` | `Repeat` (or `ClampToEdge`) | `true` | `None` |
| `template_c_srgb.png.meta` | `base_color` | `true` | `Linear` | `32.0` | `Repeat` (or `ClampToEdge`) | `true` | `None` |

## Template A — strict Linear / ClampToEdge / no mipmaps / no compression

Shipped field values: `is_srgb: false`, `mag_filter/min_filter: Linear`,
`mipmap_filter: Nearest`, `lod_min_clamp: 0.0`, `lod_max_clamp: 0.0`,
`address_mode_u/v/w: ClampToEdge`, `expand_grayscale: false`, `texture_format: None`.

- **`FaceSDF` (`packed_map_b` role `FaceSdf`)**: use exactly as shipped. The
  source must be a 16-bit single-channel grayscale PNG (PNG color type 0, bit
  depth 16). With `expand_grayscale: false` Bevy loads it as `R16Unorm` (single
  channel, 16-bit) without expanding to RGBA; no alpha channel is added.
- **Ramp LUT (`ramp_lut`)**: `genshin_ramp_10row.png` must be exactly
  `256x10` and `zzz_ramp_5x5.png` exactly `256x25`, RGBA8/RGB8 Linear. Per
  `docs/asset_spec.md` §5, set `expand_grayscale: true` for RGBA8 Ramp textures
  (the shipped template file keeps `false` because it is shared with FaceSDF;
  RGBA8 images load identically either way, while you must never set it to
  `true` for the 16-bit FaceSDF PNG).
- **MatCap (`matcap_array` layers)**: each layer is 64x64 RGBA8 Linear; like
  Ramp, use `expand_grayscale: true` per §5 when copying Template A for MatCap
  layers. The runtime array must be `TextureDimension::D2` with
  `array_layers` in `1..=8`, all layers the same width/height, and
  `matcap_layers` in `1..=8` not exceeding the actual array layer count.
  `GenshinClassic` materials must not bind a valid `matcap_array`; ZZZ `Face`
  may leave it empty; ZZZ `Body`/`Hair`/`Metal` require it when MatCap is
  enabled (low tiers such as WebLow disable MatCap and must not report
  `MissingSlot`).

For all three strict slots: `mip_level_count` must be `1`, `mipmap_filter`
must be `Nearest`, `lod_max_clamp` must be `0.0`, and every address mode must
be `ClampToEdge`. Any block-compressed format is forbidden
(`CompressionForbidden`). `mag_filter`/`min_filter` must stay `Linear` (only
the mip filter is `Nearest`).

## Template B — Linear / mipmaps and Repeat allowed

Use for `normal`, `packed_map_a` (`LightMap`/ILM or `Mix1`) and `packed_map_b`
roles `MetalMap`, `HairSpec`, `Mix0`. Fields: `is_srgb: false`,
`mag_filter/min_filter: Linear`, `mipmap_filter: Linear`, `lod_max_clamp: 32.0`,
`address_mode_u/v/w: Repeat`, `expand_grayscale: true`, `texture_format: None`.

- `Repeat` and `ClampToEdge` are both allowed for these Linear slots. The
  golden fixture sidecars use the more conservative `ClampToEdge` with the
  same `Linear` mip filter and `32.0` LOD clamp; either choice must agree
  between the `.meta` and manifest sampler declaration when both are present.
  `MirrorRepeat` and `ClampToBorder` are forbidden (`AddressModeNotClamp`).
- `normal` must be Linear (never sRGB) and may use linear normals-compatible
  block compression (`BC5` / `ETC2 RG8` (EAC RG11) / ASTC Linear variants).
- `packed_map_a` (`ILM`/`Mix1`) and `packed_map_b` (`MetalMap`/`HairSpec`/`Mix0`)
  are lossless only: no BC/ETC/ASTC block compression (`CompressionForbidden`).
  Use RGBA8 (4 channels) for all of them; `Mix0.B`'s exact `0.2` threshold and
  `ILM.A` zone bytes must be preserved.

## Template C — sRGB / mipmaps allowed

Use for `base_color`. Fields: `is_srgb: true`, `mag_filter/min_filter: Linear`,
`mipmap_filter: Linear`, `lod_max_clamp: 32.0`, `address_mode_u/v/w: Repeat`,
`expand_grayscale: true`, `texture_format: None`.

- `base_color` must load as an sRGB texture format (for example
  `Rgba8UnormSrgb`), with 3 or 4 channels. Linear (non-sRGB) formats trigger
  `ColorSpaceMismatch`.
- Colour-safe block compression is permitted (`BC7`, `ETC2 RGBA8`, `ASTC 4x4`,
  sRGB variants); `BC1`/`ETC2 RGB` and other colour compression are forbidden
  (`CompressionForbidden`). `Repeat` or `ClampToEdge` are allowed;
  `MirrorRepeat`/`ClampToBorder` are forbidden.

## Field notes

- `loader: "bevy_image::image_loader::ImageLoader"` is required; Bevy 0.20
  parses the meta as `AssetMeta<ImageLoader, ()>`.
- `asset_usage: ("MAIN_WORLD | RENDER_WORLD")` is the Bevy 0.20 bitflags
  serialization used by `AssetServer` snapshots; keep the parenthesised string
  form exactly.
- `format: FromExtension`, `texture_format: None` and `array_layout: None` are
  fixed for all templates; the actual runtime `Image` format/descriptor is
  authoritative, not the file extension.
- `array_layout` remains `None` for individual MatCap layer PNGs; the
  `Texture2DArray` is assembled from the layers listed in the manifest (or
  delivered as a KTX2/DDS array in production).
- Every slot uses Linear `mag_filter`/`min_filter`; `Nearest` sampling that
  breaks Ramp/SDF smoothness is reported as `InvalidConfig` by runtime
  diagnostics.
- Changing any value above away from the §4 constraint table causes the
  corresponding runtime diagnostic (`ColorSpaceMismatch`, `MipmapForbidden`,
  `AddressModeNotClamp`, `CompressionForbidden`, `BitDepthMismatch`,
  `ChannelCountMismatch`, `DimensionMismatch`) when the texture is loaded.
