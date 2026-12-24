# bevy_hoyo_npr

Unified **Genshin Classic** / **ZZZ Hybrid PBR** NPR character rendering plugin for **Bevy 0.20** (`bevy = "0.20.1"`, caret `>=0.20.1, <0.21`; `0.20.1` is the minimum verified version).

Milestones **M0–M4** are all implemented:

- **M0 Foundation** — frozen module boundaries and asset contract, synthetic
  Golden fixture (`assets/fixtures/golden/`), embedded WESL shaders with the
  CPU compile matrix, ECS components/resources and the headless offscreen
  rendering fixture.
- **M1 Material** — dual-preset material pipeline: `AnimeCharacterPlugin`
  composition root, Golden manifest/glTF material conversion, runtime texture
  diagnostics, both WESL shading paths and the `dual_preset` baseline.
- **M2 Outline** — constant-screen-width dual-preset outline pass and the
  `AnimeCameraPreset` screen-space depth edge light, wired into
  `AnimeCharacterPlugin` by default, with the `outline_lab` example/baseline.
- **M3 Face & Shadows** — eyebrow-through-bangs stencil overlay,
  screen-space/proxy bang shadows, `ContactShadows` integration with facial
  self-shadow masking, optional POSM close-up shadows, composed by the unified
  `AnimeFacePlugin` and covered by the `face_lab` degradation baselines.
- **M4 Post, Performance & Tools** — `LogcLutPass` post-processing, 6-slot
  budget with bindless/non-bindless material paths, three-tier quality policy
  (`PcHigh` / `MobileMedium` / `WebLow`), offline `hoyo-npr-tools`, optional
  Blender smooth-normal bake script, `skein` extras and the Look-Dev panel.

The frozen architecture and asset contracts live in
[`docs/architecture.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/architecture.md)
and
[`docs/asset_spec.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/asset_spec.md);
design background and roadmap are in
[`docs/plan.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/plan.md).
Release readiness, CI GPU runner options and known limitations are tracked in
[`docs/release_checklist.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/release_checklist.md).
See [`CHANGELOG.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/CHANGELOG.md)
for release notes.

Contributor and agent rules live in
[`AGENTS.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/AGENTS.md),
with detailed conventions in
[`docs/agents/`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/agents/).

## Quick Start

### 1. Add the dependency

The crate targets **Bevy `0.20.1`** (caret `>=0.20.1, <0.21`; `0.20.1` is the minimum verified version) and Rust **1.97.1+** (edition 2024).

From crates.io:

```toml
[dependencies]
bevy = "0.20.1"
bevy_hoyo_npr = "0.1"
```

Or pinned to a git tag while a crates.io release is not yet published:

```toml
[dependencies]
bevy = "0.20.1"
bevy_hoyo_npr = { git = "https://github.com/Hoyo-Dev/bevy-hoyo-npr", tag = "v0.1.0" }
```

Optional features:

```toml
# glTF `extras.skein` / `BEVY_skein` component injection
bevy_hoyo_npr = { version = "0.1", features = ["skein"] }
# Look-Dev inspector panel
bevy_hoyo_npr = { version = "0.1", features = ["dev"] }
```

The library itself keeps Bevy's default features off (only `std`,
`async_executor`, `bevy_log`, `bevy_asset`, `bevy_pbr`, `bevy_gltf`); your
application enables the Bevy features it needs, normally via `DefaultPlugins`.
`default` is empty, `skein` enables `dep:bevy_skein`, and `dev` enables
`dep:bevy-inspector-egui`.

### 2. Minimal application

`DefaultPlugins + AnimeCharacterPlugin` is the composition root. Attach
`AnimeCameraPreset` to the `Camera3d` and follow the camera contract
(`Msaa::Off`, `Tonemapping::Linear`, `DepthPrepass`, `NormalPrepass`); the
camera preset enforces and diagnoses that convention. `AnimePostProcessPlugin`
is mounted separately when you use LogC LUT grading (`logc_lut = Some(handle)`).

```rust,no_run
use bevy::{
    core_pipeline::{
        prepass::{DepthPrepass, NormalPrepass},
        tonemapping::Tonemapping,
    },
    prelude::*,
};
use bevy_hoyo_npr::{AnimeCameraPreset, AnimeCharacterPlugin};

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, AnimeCharacterPlugin))
        .add_systems(Startup, setup)
        .run();
}

fn setup(mut commands: Commands) {
    commands.spawn((
        Camera3d::default(),
        Msaa::Off,
        Tonemapping::Linear,
        DepthPrepass,
        NormalPrepass,
        AnimeCameraPreset::default(),
        Transform::from_xyz(0.0, 1.1, 5.0)
            .looking_at(Vec3::new(0.0, 1.1, 0.0), Vec3::Y),
    ));
    commands.spawn((
        DirectionalLight::default(),
        Transform::from_xyz(1.0, 2.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}
```

### 3. Loading glTF / manifest characters

The crate does not replace Bevy's glTF scene loader; it converts glTF/manifest
material descriptions into `AnimeCharacterMaterial` assets:

- `GoldenManifest::parse` / `GoldenManifest::from_path` parses the manifest
  material table and slot references.
- `parse_gltf_document` reads glTF materials, `extras.hoyo_npr`, `doubleSided`,
  `alphaMode` / `alphaCutoff` and validation diagnostics.
- `convert_gltf_materials(&gltf, Some(&manifest), asset, resolve)` resolves
  each `SlotAssetRef` to a `Handle<Image>` through your `AssetServer` (and
  assembles the MatCap `Texture2DArray`), returning `ConvertedMaterial`
  entries keyed by `source_material`. Priority is **manifest > glTF
  `extras.hoyo_npr`**; missing required slots are reported as diagnostics.
- Spawn Bevy glTF scene entities, then assign the converted materials to the
  matching meshes (`MeshMaterial3d<AnimeCharacterMaterial>`), and add
  `AnimeOutline` / `AnimeOutlineSettings`, `AnimeHairPart`,
  `AnimeEyebrowOverlay`, `HeadDirectionTracker` and `AnimeHeadBoneTag` as
  appropriate. See `examples/dual_preset.rs` and
  `tests/common/offscreen.rs` in the repository for a complete headless
  conversion and scene assembly.

The Golden fixture is a synthetic test asset; no HoYoverse assets are
distributed with this crate.

## Requirements

- Rust toolchain **1.97.1+** (Bevy 0.20.1 MSRV; current local stable works)
- Git
- For GPU/offscreen tests: a wgpu-compatible GPU backend (Vulkan/D3D12 on
  Windows)
- Blender 5.2 is only needed for the optional offline smooth-normal bake
  scripts, not for library/CLI tests

## Presets

- `AnimePreset::GenshinClassic` — stylized ILM/Ramp shading, hard-edge
  highlights, face SDF shadows and ID-based outline colors.
- `AnimePreset::ZzzHybridPbr` — hybrid stylized PBR with packed Mix textures,
  MatCap array, stylized GGX/hair highlights, tangent-space normal perturbation
  and HSV outline shading.

Both presets share the core plugin and WESL/multi-pass infrastructure; the full
architecture and milestones are documented in
[`docs/plan.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/plan.md).

## Material, face and outline API

### Double-sided materials

- `AnimeCharacterMaterial.double_sided: bool` (default `false`) or the builder
  `AnimeCharacterMaterial::with_double_sided(bool)`.
- `true` sets the `DOUBLE_SIDED` pipeline key bit, disables back-face culling
  (`cull_mode = None`) and flips the world normal on back faces
  (`@builtin(front_facing)`); `false` keeps the single-sided baseline.
- glTF conversion copies `materials[*].doubleSided` into the converted
  material. The eyebrow overlay inherits the material flag in addition to its
  own `double_sided` setting.

### Outline palette and fixed outline color

- `AnimeCharacterMaterial.outline_palette: Option<[[f32; 3]; 5]>` is a
  per-material five-zone Genshin outline palette in **Linear RGB**; `None`
  keeps the built-in `GENSHIN_OUTLINE_PALETTE`.
- Builder helpers:
  - `with_outline_palette(Option<[[f32; 3]; 5]>)` — Linear RGB, passed through.
  - `with_outline_color(linear_rgb)` — fixed Linear RGB color for both presets
    (in `ZzzHybridPbr` this bypasses the dynamic HSV darkening).
  - `with_outline_palette_srgb(palette)` — decodes sRGB swatches to Linear on
    the CPU at construction time.
  - `with_outline_palette_srgb_scaled(palette, darken)` — sRGB decode then
    multiply by `darken` (e.g. `0.72` to approximate Blender outline darkening).
  - Standalone helpers: `srgb_to_linear_channel`, `srgb_to_linear_rgb`,
    `outline_palette_darken`.
- Conversion happens once at construction; there are no extra uniforms or
  bindings, and the shader writes the stored Linear palette directly.

### Hair shininess and face shadow tints

- `AnimeMaterialConfig.hair_shininess` (default `16.0`) controls the analytic
  hair highlight width; values `<= 0.0` or non-finite fall back to `16.0`, and
  values below `1.0` clamp to `1.0` in the highlight formula. `5.4` reproduces
  the wide soft Blender `SP Shininess` band. Overall strength remains
  `specular_color * specular_intensity * LightMap.r`; `HairSpec.R/G/B` are
  independent lobe masks (`R` neutral `1.0`, `G` neutral `0.5`, `B` neutral
  `0.5`).
- `AnimeMaterialConfig.face_shadow_day_tint: Option<[f32; 3]>` and
  `face_shadow_night_tint: Option<[f32; 3]>` are optional Linear RGB `Face`
  shadow colors. When either is set, the `Face` ramp color is replaced by a
  soft tint factor interpolated between `[1, 1, 1]` and the day/night-blended
  tint using the FaceSDF shadow factor; `None` (default) keeps the
  `ramp_lut` path pixel-identical. An unset side is treated as `[1, 1, 1]`.
- Both fields are optional, backward-compatible extensions to the v1 manifest
  and glTF `extras.hoyo_npr` config.

### Alpha modes

- `AnimeMaterialConfig.alpha_mode: AnimeAlphaMode`:
  - `Opaque` (default) — unchanged opaque behavior.
  - `Mask(cutoff)` — enables `MAY_DISCARD` in prepass and main pass, discarding
    fragments where `base_color.a * alpha_multiplier < cutoff`.
  - `Blend` — transparent queue blending, outputting
    `saturate(base_color.a * alpha_multiplier)`.
- `AnimeMaterialConfig.alpha_multiplier` (default `1.0`) scales `base_color.a`
  in `Mask` and `Blend` modes (useful when a texture's alpha is fully opaque
  but the material needs overall translucency). Non-positive/non-finite values
  fall back to `1.0`.
- Builders `with_alpha_mode` and `with_alpha_multiplier` update both the config
  and uniform payload.
- glTF conversion parses `alphaMode` (`OPAQUE` / `MASK` / `BLEND`) and
  `alphaCutoff` (default `0.5`); manifest entries may also specify
  `alpha_mode` / `alpha_multiplier` / `alpha_cutoff`.

### Eyebrow overlay settings

- `AnimeEyebrowOverlaySettings { opacity: f32, double_sided: bool }` on an
  `AnimeEyebrowOverlay` entity; defaults keep the debug-overlay behavior
  (`opacity = 0.85`, single-sided / back-face culled).
- When the entity also carries an `AnimeCharacterMaterial`, the overlay samples
  the material's `base_color` texture (including vertex UV forwarding and
  non-uniform eyebrow atlas layouts) and inherits `material.double_sided`
  (`settings.double_sided || material.double_sided`).

### ZZZ normal mapping

- `ZzzHybridPbr` perturbs the world normal with the tangent-space normal map:
  decode `xy * 2 - 1`, reconstruct `z = sqrt(max(1 - x² - y², 0))`, build a
  Gram-Schmidt TBN using the vertex tangent and `tangent.w` handedness (with a
  deterministic fallback tangent when tangents are absent/unusable), and
  normalize. Near-neutral samples (`|xy| < 0.01`, including `[128, 128, 255]`)
  are treated as exactly zero so flat normal maps preserve the ZZZ baseline
  pixel-identically. The CPU reference is `zzz_decode_normal_sample` /
  `zzz_apply_normal_map`.

### Automatic `_SMOOTH_NORMAL` runtime fallback

- `AnimeOutlinePlugin` runs an idempotent mesh check each frame: for any mesh
  marked `AnimeOutline` that lacks a complete valid `w == 1` `_SMOOTH_NORMAL`
  attribute, it generates the tangent-space smooth normals in place as an
  independent `Float32x4` attribute (`_SMOOTH_NORMAL`).
- The original `NORMAL` / `TANGENT` attributes are never overwritten; the weld
  and area-weighted averaging rules are deterministic and shared with
  `hoyo-npr-tools` / the Blender bake script. If a mesh has neither usable
  tangents nor UVs, the fallback uses object-space smooth normals and emits the
  stable `ANIME_SMOOTH_NORMAL_NO_BASIS` warning once without panicking.
- Authored `_SMOOTH_NORMAL` attributes are still preferred when valid; invalid
  or partial attributes are repaired by the same fallback path.

## Known limitations and platform scope

### `GltfLoader` duplicate-registration warning and zero-warning setup

Bevy `0.20.1` keeps its `GltfLoader` private inside `GltfPlugin::finish()` and
exposes no API to mutate or replace an already-registered loader.
By default, `AnimeAssetPlugin` (and therefore `AnimeCharacterPlugin`) registers
a glTF loader configured with the `_SMOOTH_NORMAL` custom vertex attribute
(both `_SMOOTH_NORMAL` and the stripped `SMOOTH_NORMAL` gltf-json spelling), so
adding `AnimeCharacterPlugin` after `GltfPlugin` triggers Bevy's duplicate-loader
`WARN` in `bevy_asset::server::loaders::AssetLoaders::push` and the newly
registered loader becomes active. `_SMOOTH_NORMAL` loading works normally, but
the `WARN` is expected with the default configuration.

For **zero warnings**, configure the custom vertex attributes on `GltfPlugin`
yourself and mount the plugin without the loader override:

- Use `AnimeCharacterPlugin::without_gltf_loader_override()` when you use the
  composition root (`DefaultPlugins + AnimeCharacterPlugin`).
- Use `AnimeAssetPlugin::without_gltf_loader_override()` when you mount the
  asset sub-plugin directly.
- Both also accept `AnimeAssetPlugin { register_gltf_loader: false }` /
  `AnimeCharacterPlugin { register_gltf_loader: false }`; the bare
  `AnimeAssetPlugin` / `AnimeCharacterPlugin` values and `::default()` keep
  `register_gltf_loader = true` for full backward compatibility.

```rust
use bevy::{gltf::GltfPlugin, prelude::*};
use bevy_hoyo_npr::{
    AnimeCharacterPlugin, SMOOTH_NORMAL_ATTRIBUTE_NAME, smooth_normal_attribute,
};

fn main() {
    App::new()
        .add_plugins(DefaultPlugins.set(
            GltfPlugin::default()
                .add_custom_vertex_attribute(
                    SMOOTH_NORMAL_ATTRIBUTE_NAME,
                    smooth_normal_attribute(),
                )
                // gltf-json strips one leading underscore from custom semantics,
                // so register both the glTF spelling and the stripped lookup key.
                .add_custom_vertex_attribute("SMOOTH_NORMAL", smooth_normal_attribute()),
        ))
        .add_plugins(AnimeCharacterPlugin::without_gltf_loader_override())
        .run();
}
```

This leaves Bevy's preconfigured `GltfLoader` as the only registered loader, so
`_SMOOTH_NORMAL` still loads and no duplicate-loader warning is emitted.

### `AnimeDayNight` scope in ZZZ

The ZZZ `256×25` 5×5 Ramp atlas contains a single curve group with no
independent night rows. In `ZzzHybridPbr`, `AnimeDayNight.weight` only drives
the optional `Face` `face_shadow_day_tint` / `face_shadow_night_tint`
interpolation; `Body` / `Hair` / `Metal` ramp shading is intentionally
unaffected. Apply global ZZZ night grading through `LogcLutPass` or by
switching/replacing the `ramp_lut` texture instead of expecting
`AnimeDayNight` to select ZZZ night rows.

### Verified vs. unverified platforms

- **Verified locally**: Windows 11 + Vulkan on an NVIDIA GeForce RTX 4090 for
  the full offscreen GPU regression suite (see
  [`docs/release_checklist.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/release_checklist.md)).
- **Needs separate verification** (do not treat as passing):
  - Web / WASM (`wasm32-unknown-unknown` compile and WebGPU browser runtime,
    including `WebLow` and `ANIME_STENCIL_UNSUPPORTED` paths);
  - Android / iOS mobile devices (`MobileMedium`, proxy hair shadows and mobile
    GPU backends);
  - macOS / Metal backend;
  - DX12 full M4 baseline regression (only a historical DX12 offscreen smoke
    was run; `m4_tier_*` baselines were not generated on DX12);
  - uniform-buffer skinning path (`SKINS_USE_UNIFORM_BUFFERS`, used when
    storage-buffer limits are low);
  - optional Blender 5.2 headless smooth-normal bake script (`tools/blender/`).

## Workspace layout

```text
bevy_hoyo_npr          # root library crate + examples
crates/hoyo-npr-tools  # offline Rust CLI (sdf-build / texture-check / texture-pack / info / inspect-png)
tools/blender/         # optional Blender 5.2 smooth-normal bake scripts
assets/fixtures/golden/# deterministic synthetic Golden fixture + manifest
docs/plan.md           # architecture plan and roadmap
docs/architecture.md   # frozen module boundaries, material layout and render passes (FND-02)
docs/asset_spec.md     # frozen texture/glTF/golden fixture asset contract (FND-02)
docs/quality_tiers.md  # three-tier quality matrix, fallback switches and verification status (PERF-02)
docs/skein.md          # `skein` feature: glTF extras.skein / BEVY_skein injection (TOOL-03)
docs/release_checklist.md # release checklist, CI GPU plan, known limitations (DOC-01)
scripts/check.ps1      # local verification script
```

The `refs/` directory is **local-only reference material** and is ignored by
git; no game-derived assets are committed to this repository.

## Examples

Run every example from the repository root with `cargo run --example <name>`.
The offscreen render examples (`dual_preset`, `outline_lab`, `face_lab`,
`quality_tiers`) write PNGs to the git-ignored `tests/output/` directory and
accept `--update-baselines` to refresh the committed regression baselines in
`tests/baselines/`.

| Example | Feature | Purpose |
| --- | --- | --- |
| `smoke` | default | Minimal `MinimalPlugins + AnimeCharacterPlugin` build smoke test |
| `dual_preset` | default | M1 Genshin Classic / ZZZ Hybrid PBR 256x256 offscreen render; `--update-baselines` refreshes `m1_*` |
| `outline_lab` | default | M2 outline + screen-space depth edge light render and telemetry; `--update-baselines` refreshes `m2_*` |
| `face_lab` | default | M3 face degradation tiers (`PcHigh` / `MobileMedium` / `WebLow`); `--update-baselines` refreshes `m3_*` |
| `quality_tiers` | default | M4 full-scene three-tier quality comparison (`--headless`, `--update-baselines` refreshes `m4_tier_*`) |
| `lookdev` | `dev` | Headless Look-Dev smoke (`--headless`); requires `--features dev` for the real panel state |
| `gen_golden_fixtures` | default | Deterministically regenerates `assets/fixtures/golden/` (static + rigged/morph fixtures) |

```powershell
cargo run --example smoke
cargo run --example dual_preset
cargo run --example outline_lab
cargo run --example face_lab
cargo run --example quality_tiers -- --headless
cargo run --example lookdev --features dev -- --headless
cargo run --example gen_golden_fixtures

# Refresh committed baselines
cargo run --example dual_preset -- --update-baselines
cargo run --example outline_lab -- --update-baselines
cargo run --example face_lab -- --update-baselines
cargo run --example quality_tiers -- --update-baselines
```

## Tools and specification documents

- [`docs/architecture.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/architecture.md)
  — frozen module ownership, material/plugin interfaces, render-stage order,
  quality matrix and feature flags.
- [`docs/asset_spec.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/asset_spec.md)
  — texture/glTF/Golden fixture asset contract, `_SMOOTH_NORMAL` encoding and
  `.meta` conventions.
- [`docs/quality_tiers.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/quality_tiers.md)
  — `AnimeQualityPreset` matrix, `AnimeQualityFeatures` query API and
  per-module fallback switches.
- [`docs/skein.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/skein.md)
  — glTF `extras.skein` / `BEVY_skein` component injection and the registered
  Reflect type paths.
- [`docs/release_checklist.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/release_checklist.md)
  — release gate, CI offscreen GPU runner plan, verified platforms and known
  limitations.
- [`crates/hoyo-npr-tools/README.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/crates/hoyo-npr-tools/README.md)
  — `hoyo-npr-tools` CLI (`sdf-build`, `texture-check`, `texture-pack`).
- [`tools/blender/README.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/tools/blender/README.md)
  — Blender 5.2 headless smooth-normal bake script and self-test (requires a
  Blender 5.2 environment to verify).
- [`tests/README.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/tests/README.md)
  — headless offscreen fixture, GPU test inventory and platform verification
  notes.

Offline asset tooling quick commands (also see
[`crates/hoyo-npr-tools/README.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/crates/hoyo-npr-tools/README.md)):

```powershell
# Validate the Golden fixture manifest/textures (expects [] and exit code 0)
cargo run -p hoyo-npr-tools -- texture-check --manifest assets/fixtures/golden/manifest.json
```

## M1 dual-preset example and baselines

`examples/dual_preset.rs` loads `assets/fixtures/golden/manifest.json` and
`character.gltf`, converts both preset material sets (`GenshinClassic` and
`ZzzHybridPbr`), renders windowless 256x256 offscreen scenes with `Msaa::Off`,
`Tonemapping::Linear`, `DepthPrepass`, `NormalPrepass`, `HeadDirectionTracker`
and `AnimeDayNight`, and writes `m1_genshin.png` / `m1_zzz.png` to the
git-ignored `tests/output/` directory:

```powershell
# Headless render (default); writes tests/output/m1_genshin.png and m1_zzz.png
cargo run --example dual_preset

# Refresh the committed regression baselines in tests/baselines/
cargo run --example dual_preset -- --update-baselines
```

`tests/dual_preset_baseline.rs` renders both presets offscreen and compares
background/face/body/hair/metal region means against `tests/baselines/m1_*.png`,
checks that the presets are visually distinct, validates all eight Golden
materials with zero texture diagnostics, and asserts no wgpu validation errors
are logged. It is ignored by the CPU gate and runs with `.\scripts\check.ps1 -Gpu`.

## M2 outline lab, quality switches and baselines

`examples/outline_lab.rs` loads the Golden fixture manifest, `character.gltf`
material definitions and textures, converts both preset material sets, and
renders windowless 256x256 offscreen scenes with `AnimeOutline` +
`AnimeOutlineSettings` (Genshin five-zone palette / ZZZ dynamic HSV darkening)
and `AnimeCameraPreset` (`Msaa::Off`, `Tonemapping::Linear`, `DepthPrepass`,
`NormalPrepass`, screen-space depth edge light). It writes
`m2_genshin_outline.png` / `m2_zzz_outline.png` to `tests/output/` by default:

```powershell
# Headless render (default); writes tests/output/m2_*_outline.png
cargo run --example outline_lab

# Refresh the committed regression baselines in tests/baselines/
cargo run --example outline_lab -- --update-baselines
```

The example also renders outline-off and edge-light-off variants and prints
concise telemetry: frame/capture timing, outline mesh and vertex counts, pass
states, and pixel coverage for outline and depth edge light.

Outline and depth edge light quality controls:

- Top-level plugin composition: `AnimeCharacterPlugin` mounts
  `AnimeAssetPlugin`, `AnimeRigSyncPlugin`, `AnimeMaterialPlugin`,
  `AnimeOutlinePlugin` and `AnimeCameraPresetPlugin` exactly once; it remains
  safe to build under `MinimalPlugins`.
- Outline: mark a character mesh with the `AnimeOutline` component; its
  `AnimeOutlineSettings` controls `enabled`, screen-pixel `width`, depth clamp
  (`depth_min` / `depth_max`), `vertex_color_weight` (`Auto` resolves to
  vertex-color alpha for `GenshinClassic` and red for `ZzzHybridPbr`) and
  `z_bias`. Setting `enabled = false` (or a zero weight) skips the outline shell.
  A per-material `outline_palette` override (see above) replaces the built-in
  Genshin palette / ZZZ HSV formula.
- Screen-space depth edge light: `AnimeCameraPreset` enables it on the camera
  and adds the prepass contract (`Msaa::Off`, `DepthPrepass`, `NormalPrepass`);
  `AnimeRenderFeatures { depth_edge_light, hair_shadow }` via
  `set_global_render_features` gates the material shader-def
  (`DEPTH_EDGE_LIGHT_ENABLED` / `HAIR_SHADOW_ENABLED`). Non-`Off` MSAA triggers
  the `ANIME_MSAA_CONFLICT` diagnostic and automatically disables the
  prepass-sampled features. `AnimeQualityPreset::{PcHigh, MobileMedium, WebLow}`
  intersects the camera booleans with the quality matrix (`WebLow` disables
  prepasses and edge light while keeping the basic outline).

`tests/outline_lab_baseline.rs` renders both presets with outline + edge light,
compares region means against `tests/baselines/m2_*_outline.png`, verifies that
disabling outline and disabling depth edge light each restore a visible
difference, checks both presets stay visually distinct, and asserts zero wgpu
validation errors. It is ignored by the CPU gate and runs with
`.\scripts\check.ps1 -Gpu`.

## M3 face lab and degradation baselines

`AnimeFacePlugin` is the unified face composition root: it mounts
`AnimeRigSyncPlugin`, `EyebrowOverlayPlugin`, `HairShadowPlugin`,
`AnimeContactShadowPlugin` and `CharacterCloseupShadowPlugin` once each, and
`AnimeCharacterPlugin` mounts `AnimeFacePlugin` once by default while remaining
safe under `MinimalPlugins`.

`examples/face_lab.rs` renders the same face-lab proxy scene windowless at
256x256 under three quality/degradation combinations and writes them to
`tests/output/` by default:

- `m3_high_full.png` (`PcHigh`): stencil eyebrow overlay through bangs,
  screen-space bang shadow mask/sampling, `ContactShadows` and POSM on;
- `m3_medium_proxy.png` (`MobileMedium`): eyebrow overlay and screen-space hair
  mask off, `AnimeHairShadowProxy` multiply-blend proxy pass on,
  `ContactShadows` on, POSM off;
- `m3_low_minimal.png` (`WebLow`): all advanced face/prepass/shadow features
  off, only the base face material remains.

```powershell
# Headless render (default); writes tests/output/m3_*.png
cargo run --example face_lab

# Refresh the committed regression baselines in tests/baselines/
cargo run --example face_lab -- --update-baselines
```

`tests/face_lab_baseline.rs` compares region means against
`tests/baselines/m3_*.png`, asserts the per-tier hair/contact/POSM/prepass/
eyebrow plans, checks the three renders are visibly distinct (eyebrow overlay
and proxy darkening included), and asserts zero wgpu validation errors. It is
ignored by the CPU gate and runs with `.\scripts\check.ps1 -Gpu`.

M3 verification status: the eyebrow overlay pass requires a depth-stencil
format; on this machine's Vulkan backend (NVIDIA GeForce RTX 4090),
`Depth32FloatStencil8 = true` and `Depth24PlusStencil8 = true`, and the
`face_lab` baselines were captured on that backend and verified by the serial
GPU gate (`.\scripts\check.ps1 -Gpu`). Web/Mobile/Metal real-device behavior
and Blender 5.2 remain **to be verified separately** in their own environments.

## M4 post-processing, quality tiers and tools

- **LogC LUT post-processing** — `AnimePostProcessPlugin` / `LogcLutPass`
  (`src/post/`) runs before linear tonemapping when the camera has
  `Tonemapping::Linear` and `AnimeCameraPreset::logc_lut = Some(handle)`.
  Mount `AnimePostProcessPlugin` explicitly alongside `AnimeCharacterPlugin`
  when using it.
- **6-slot budget and bindless** — `AnimeCharacterMaterial` stays at 6 texture
  and 6 sampler slots; bindless and forced non-bindless paths are covered by
  `tests/bindless_regression.rs`.
- **Three-tier quality policy** — `AnimeQualityPreset::{PcHigh, MobileMedium,
  WebLow}` with `AnimeQualityFeatures`, documented in
  [`docs/quality_tiers.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/quality_tiers.md)
  and demonstrated by `examples/quality_tiers.rs` / `tests/quality_tiers.rs`.
- **Offline tools** — `crates/hoyo-npr-tools` provides `sdf-build`,
  `texture-check` and `texture-pack`; `tools/blender/` contains the optional
  Blender 5.2 smooth-normal bake script (requires Blender 5.2 to verify).
- **`skein` and Look-Dev** — the `skein` feature installs `SkeinPlugin`
  (`handle_brp = false`) for `extras.skein` / `BEVY_skein` injection; the `dev`
  feature compiles the Look-Dev panel (`examples/lookdev.rs`).

## Real-model hardening fixes

Real-model acceptance (`d073304`, `4200a3e`, `77b3cac`, `c47d38f`) added and
fixed:

- glTF `doubleSided` / `alphaMode` / `alphaCutoff` conversion, per-material
  `double_sided`, `outline_palette` builder helpers and fixed outline color,
  Genshin `256×20` ramp compatibility (two duplicated rows per logical row);
- depth-tested screen-space hair mask and face/hair material controls
  (`hair_shininess`, optional `face_shadow_day_tint` /
  `face_shadow_night_tint`);
- ZZZ tangent-space normal mapping with neutral-sample and fallback-tangent
  safeguards, textured eyebrow overlay with `AnimeEyebrowOverlaySettings`
  opacity / double-sided inheritance, and vertex-UV forwarding for non-uniform
  eyebrow atlases;
- automatic runtime `_SMOOTH_NORMAL` fallback for outline meshes without valid
  authored smooth normals;
- release-prep cleanup: fixed `logc_lut` rustdoc intra-doc link and redundant
  `Core3d` set-hierarchy edge warning, hid the internal `MultiphaseProbePlugin`
  surface from public docs while keeping `tests/multiphase_probe.rs` compiling,
  and completed crate-level rustdoc, README and CHANGELOG.

## Verification

From the repository root (PowerShell):

```powershell
# Fast development check (fmt + cargo check --workspace --all-targets + lib tests)
.\scripts\check.ps1 -Fast

# Full CPU gate (fmt + clippy -D warnings + all workspace tests, --all-features)
.\scripts\check.ps1

# GPU-only tests (ignored by the default CPU gate; offscreen rendering tests)
.\scripts\check.ps1 -Gpu
```

The default CPU gate intentionally does not repeat `cargo check`: `clippy
--all-targets --all-features` already type-checks every target. The full CPU
and GPU gates must not run in parallel; see
[`docs/release_checklist.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/release_checklist.md)
for the release verification record and platform limitations.

## License and attribution

Licensed under either of **MIT OR Apache-2.0**, at your option (see
[`LICENSE-MIT`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/LICENSE-MIT)
and
[`LICENSE-APACHE`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/LICENSE-APACHE)).

The architecture and asset workflow take conceptual inspiration from the
community project [`PaoloESAN/gacha-setup`](https://github.com/PaoloESAN/gacha-setup)
and related Blender shader resources. That project is GPL-3.0 and contains
Blender `.blend` assets; **no code, shader graph assets, models or textures are
copied from it** (zero GPL code, zero game original assets), and this
repository contains no game assets from HoYoverse or any other game. `refs/` is
local-only reference material and is never committed.
