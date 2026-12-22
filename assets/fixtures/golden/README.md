# Golden Reference Asset Fixture (FND-04 static + FND-05 rigged/morph)

This directory contains a fully synthetic, self-generated golden fixture for
`bevy_hoyo_npr`. It is licensed under the repository's `MIT OR Apache-2.0` dual
license. No HoYoverse or other game assets, no external images/meshes, and no
third-party textures are embedded; every pixel and vertex is produced by the
deterministic generator in `tests/common/golden_gen/`.

This fixture README is separate from the repository root `README.md` (FND-04/FND-05
must not modify the root README).

## Generation and verification

- Regenerate all files in this directory:

  ```powershell
  cargo run --example gen_golden_fixtures
  ```

- Deterministic rebuild check and fixture validation tests:

  ```powershell
  cargo test --test golden_fixtures
  cargo test --test rigged_morph_fixture
  ```

- PRNG: xorshift32 (`x ^= x << 13; x ^= x >> 17; x ^= x << 5`) with fixed seed
  `1196379204` (`0x474F4C44`, ASCII "GOLD"). Texture pixels use integer formulas only;
  the seed drives only the deterministic 4x4 accent block in `base_color.png`.
- PNG encoding: PNG signature, only `IHDR`, one `IDAT`, `IEND` chunks; deterministic
  per-row filter selection (0-4) and fixed-Huffman deflate stream; no `tIME`, `tEXt`,
  `iTXt`, `zTXt`, `pHYs`, `gAMA` or `sRGB` chunks. Color space comes from `.meta`/manifest.
- glTF encoding: fixed key order, 2-space pretty JSON, LF newline; little-endian fixed
  buffer layout; deterministic vertex/index order; no timestamps or absolute paths.

## File list and metadata

| Texture id | Path | Size | PNG | Color space | Sampler / meta template |
| --- | --- | --- | --- | --- | --- |
| `base_color` | `textures/base_color.png` | 64x64 | rgba8 (8, 4 ch) | srgb | C: sRGB/Clamp/Linear-mip/lod_max 32.0 |
| `normal` | `textures/normal.png` | 64x64 | rgba8 (8, 4 ch) | linear | B: Clamp/Linear-mip/lod_max 32.0 |
| `genshin_ilm` | `textures/genshin_ilm.png` | 64x64 | rgba8 (8, 4 ch) | linear | B: Clamp/Linear-mip/lod_max 32.0 |
| `genshin_metal_map` | `textures/genshin_metal_map.png` | 64x64 | rgba8 (8, 4 ch) | linear | B: Clamp/Linear-mip/lod_max 32.0 |
| `genshin_hair_spec` | `textures/genshin_hair_spec.png` | 64x64 | rgba8 (8, 4 ch) | linear | B: Clamp/Linear-mip/lod_max 32.0 |
| `face_sdf` | `textures/face_sdf.png` | 64x64 | gray16 (16, 1 ch) | linear | A: Clamp/Nearest-mip/lod_max 0.0 |
| `genshin_ramp_10row` | `textures/genshin_ramp_10row.png` | 256x10 | rgba8 (8, 4 ch) | linear | A: Clamp/Nearest-mip/lod_max 0.0 |
| `zzz_mix1` | `textures/zzz_mix1.png` | 64x64 | rgba8 (8, 4 ch) | linear | B: Clamp/Linear-mip/lod_max 32.0 |
| `zzz_mix0` | `textures/zzz_mix0.png` | 64x64 | rgba8 (8, 4 ch) | linear | B: Clamp/Linear-mip/lod_max 32.0 |
| `zzz_ramp_5x5` | `textures/zzz_ramp_5x5.png` | 256x25 | rgba8 (8, 4 ch) | linear | A: Clamp/Nearest-mip/lod_max 0.0 |
| `matcap_layer_00` | `textures/matcap/layer_00.png` | 64x64 | rgba8 (8, 4 ch) | linear | A: Clamp/Nearest-mip/lod_max 0.0 |
| `matcap_layer_01` | `textures/matcap/layer_01.png` | 64x64 | rgba8 (8, 4 ch) | linear | A: Clamp/Nearest-mip/lod_max 0.0 |
| `matcap_layer_02` | `textures/matcap/layer_02.png` | 64x64 | rgba8 (8, 4 ch) | linear | A: Clamp/Nearest-mip/lod_max 0.0 |
| `matcap_layer_03` | `textures/matcap/layer_03.png` | 64x64 | rgba8 (8, 4 ch) | linear | A: Clamp/Nearest-mip/lod_max 0.0 |

Every PNG has a same-path `.png.meta` sidecar (Bevy 0.20 `ImageLoaderSettings` RON).
`base_color.png` is the only sRGB texture (`is_srgb: true`); all other PNGs are Linear
(`is_srgb: false`). `face_sdf.png` is 16-bit single-channel grayscale (`expand_grayscale:
false`, loads as `R16Unorm`). Ramp textures, `face_sdf.png` and all four MatCap layers use
Template A: `ClampToEdge` on U/V/W, `mipmap_filter: Nearest`, `lod_max_clamp: 0.0`,
no mipmaps and no compression. Template B/C files use `ClampToEdge`, `mipmap_filter:
Linear`, `lod_max_clamp: 32.0` in their `.meta`; their manifest `sampler` fields match.
The manifest records `mipmaps: false` and `compression: "none"` for every golden PNG

## Known pixel coordinates and values

- `genshin_ilm.png` (64x64 RGBA8 Linear): R = highlight/metal multiplier
  `51 + (x * 179) / 63`; G = shadow AO `64 + (y * 160) / 63`; B = hard-edge threshold
  `64 + 2 * ((3x + 2y) mod 64)`; A = 5-zone material ID in vertical bands
  `(x * 5) / 64` with bytes `[26, 77, 128, 179, 230]` (zones 0..4 via
  `floor(A * 5 / 255)`). Known pixels: `(0, 0).A = 26`, `(63, 0).A = 230`.
- `zzz_mix1.png` (64x64 RGBA8 Linear): R = ShadingID in 5 vertical bands `(x * 5) / 64`
  with bytes `[26, 77, 128, 179, 230]`; G = Metallic in 3 horizontal bands
  `(y * 3) / 64` with bytes `[0, 128, 255]`; B = SpecularMask in 4 quadrants
  `(x < 32, y < 32)` = 32, `(x >= 32, y < 32)` = 96, `(x < 32, y >= 32)` = 160,
  `(x >= 32, y >= 32)` = 224; A = 1.0 (255).
- `zzz_mix0.png` (64x64 RGBA8 Linear, exact 0.2 threshold pixels): R = AO = 255;
  G = Roughness `11 + ((x + y) * 239) / 126`, range 11..250 (0.0431..0.9804, always
  >= 0.04); A = MatCap layer selector in 4 vertical bands `x / 16` with bytes
  `[0, 32, 64, 96]`, so `x in 48..63` has A = 96 (96/255 = 0.3765 -> floor(0.3765 * 8)
  = layer 3). B = composite MatCap/Emissive mask by row: y 0..15 -> 0; y 16..31 ->
  50 (`50/255 = 0.1961 < 0.2`, MatCap branch); y 32..39 -> 51 (`51/255 = 0.2` exact
  boundary, Emissive branch with zero mask); y 40..47 -> 52 (`52/255 = 0.2039 > 0.2`,
  Emissive branch); y 48..63 -> 255. Known pixels: `(10, 5).B = 0`, `(10, 20).B = 50`,
  `(10, 35).B = 51`, `(10, 44).B = 52`, `(10, 60).B = 255`, `(50, 10).A = 96` and
  `(50, 10).B = 0`.
- `face_sdf.png` (64x64 16-bit grayscale Linear): symmetric horizontally;
  `dx = max(0, |2x - 63| - 1)` in 0..62; value =
  `round(65535 * (0.65 * dx / 62 + 0.35 * y / 63))`. Known pixels: `(31, 0) = 0`,
  `(32, 0) = 0`, `(0, 63) = 65535`, `(63, 63) = 65535`; both 0 and 65535 extremes exist
  and `(x, y) == (63 - x, y)` holds for every pixel.
- `genshin_ramp_10row.png` (256x10 RGBA8 Linear): exactly 10 rows, A = 255;
  `row = zone + (night ? 5 : 0)`; rows 0..4 are warm day shadows (red-lit) and rows
  5..9 are cool night shadows (blue-lit); each row is monotonic in U with distinct
  shadow/lit endpoints; row center `v = (row + 0.5) / 10`. All 10 rows differ.
- `zzz_ramp_5x5.png` (256x25 RGBA8 Linear): exactly 25 rows, A = 255;
  `row = shading_id * 5 + level`; all 25 rows are distinct and monotonic in U; row
  center `v = (row + 0.5) / 25`.
- MatCap layers (`textures/matcap/layer_00.png` .. `layer_03.png`, 64x64 RGBA8 Linear):
  four distinct radial highlight gradients with distinct centers/tints (cool blue,
  warm gold, teal green, violet magenta), A = 255 everywhere.
- `normal.png` (64x64 RGBA8 Linear): flat tangent-space normal `[128, 128, 255, 255]`
  at every pixel.
- `base_color.png` (64x64 RGBA8 sRGB): four synthetic quadrants (skin top-left, warm
  hair gradient top-right, steel bottom-left, 8x8 cloth checker bottom-right) plus a
  deterministic 4x4 PRNG accent block; A = 255 everywhere.
- `genshin_metal_map.png` / `genshin_hair_spec.png` (64x64 RGBA8 Linear): R/G/B
  synthetic masks; hair spec R has three bands 0 (rows 0..20), 128 (21..41), 255 (42..63);
  A = 255 everywhere.

## glTF static mesh (`meshes/character.gltf` + `character.bin`)

- `character.gltf` JSON size: 12948 bytes; `character.bin` size: 3072 bytes.
- Scene root node `GoldenCharacter` has children `Body`, `Face`, `Hair`, `Metal`,
  `Head`; `Head` carries `AnimeHeadBoneTag` extras (`skein`). `Hair` carries
  `AnimeHairPart` + `AnimeOutline` + `AnimeOutlineSettings`, while `Body`/`Face`/
  `Metal` carry `AnimeOutline` extras.
- Four primitives/materials named `body`, `face`, `hair`, `metal`; each primitive is a
  9-vertex (3x3) planar quad grid with 24 `UNSIGNED_SHORT` indices (8 triangles) and the
  complete attribute set `POSITION`, `NORMAL`, `TANGENT`, `TEXCOORD_0`, `COLOR_0`
  (RGBA float vertex color: R = shadow weight/ZZZ outline weight, A = Genshin outline
  weight) and `_SMOOTH_NORMAL` (VEC4 float: octahedral encoded tangent-space smooth
  normal in `x/y`, `z = 0.0`, `w = 1.0`; encoded with T=+X, B=+Y, N=+Z).
- Materials are placeholder glTF PBR materials with `extras.hoyo_npr` describing the
  Genshin preset config; `manifest.json` lists the authoritative 8 dual-preset materials
  (`genshin_*` and `zzz_*` for body/face/hair/metal) with explicit slot mappings and
  `packed_map_b_role` / `material_kind` config values.

## glTF rigged/morph mesh (`meshes/rigged_morph.gltf` + `rigged_morph.bin`)

- `rigged_morph.gltf` JSON size: 15773 bytes; `rigged_morph.bin` size: 4172 bytes.
- Scene root `GoldenRig` has children `Body`, `Face`, `Eyes`, `Hair`, `Root`; `Root`
  has child bone `Head` at translation `[0.0, 1.75, 0.0]` carrying `AnimeHeadBoneTag`
  extras (`skein`). `Body`/`Face` carry `AnimeOutline`, `Eyes` carries
  `AnimeEyebrowOverlay`, and `Hair` carries `AnimeHairPart` + `AnimeOutline` +
  `AnimeOutlineSettings`.
- One skin (`GoldenSkin`) with joint order `[Root, Head]`, explicit
  `inverseBindMatrices` (`Root` identity, `Head` translation `[0, -1.75, 0]`), and
  per-vertex `JOINTS_0` (VEC4 `UNSIGNED_SHORT`) / `WEIGHTS_0` (VEC4 float) whose weights
  sum to exactly 1.0. `body` is 100% `Root`; `eyes`/`hair` are 100% `Head`; `face`
  blends `Head`/`Root` as rows `0.5/0.5`, `0.75/0.25`, `1.0/0.0` from bottom to top.
- Four primitives/materials named `body`, `face`, `eyes`, `hair`; every primitive is a
  9-vertex (3x3) planar quad grid with 24 `UNSIGNED_SHORT` indices and the full attribute
  set `POSITION`, `NORMAL`, `TANGENT`, `TEXCOORD_0`, `COLOR_0`, `_SMOOTH_NORMAL`
  (VEC4 float octahedral XY, `z = 0.0`, `w = 1.0`, T=+X, B=+Y, N=+Z), `JOINTS_0`,
  `WEIGHTS_0`.
- `face` has one morph target named `puff` (`mesh.extras.targetNames = ["puff"]`,
  `mesh.weights = [0.0]`). Its `POSITION` deltas expand the face around its center
  `(0.0, 1.5)`: `dx = 0.6 * x`, `dy = 0.6 * (y - 1.5)`, `dz = 0.15`, so weight `1.0`
  visibly puffs the face outward; the grid spans x `[-0.3125, 0.3125]`, y `[1.25, 1.75]`.
- Geometry layout (glTF coordinates): body x `[-1, 1]`, y `[0, 1]`; face y `[1.25, 1.75]`;
  eyes x `[-0.15, 0.15]`, y `[1.43, 1.55]`, z `0.25`; hair x `[-0.375, 0.375]`,
  y `[1.75, 2.0625]`.

## Manifest (`manifest.json`)

- Schema version 1, `fixture_id = "golden"`, `generator = "bevy_hoyo_npr.golden_fixture.v1"`,
  fixed seed `1196379204`; mesh entries `golden_static` and `golden_rigged_morph` (features
  `["skin", "morph"]`, primitives `body`/`face`/`eyes`/`hair`); 14 texture entries (including
  all four MatCap layers); one `matcap_arrays` entry `zzz_matcap`; 8 material entries.
- Every texture entry records path, role, dimensions, PNG color type/bit depth/channels,
  color space, sampler, `mipmaps: false`, `compression: "none"`, and the SHA-256 of the
  committed PNG bytes. Any fixture change must regenerate the manifest and SHA-256 values.
- `.meta` bitflags field `asset_usage` is frozen as `("MAIN_WORLD | RENDER_WORLD")`, matching
  Bevy 0.20 RON serialization (tested by loading every texture through the asset server).
