# bevy_hoyo_npr

Unified **Genshin Classic** / **ZZZ Hybrid PBR** NPR character rendering plugin for **Bevy 0.20** (pinned to `=0.20.1`).

Milestone **M1** delivered the dual-preset material pipeline: the workspace
provides the unified plugin composition root (`AnimeCharacterPlugin`), Golden
manifest/glTF material conversion, runtime texture diagnostics, both WESL shading
paths and an offscreen dual-preset baseline example. Milestone **M2** adds the
constant-screen-width dual-preset outline pass and the `AnimeCameraPreset`
screen-space depth edge light, both wired into `AnimeCharacterPlugin` by
default, together with the `outline_lab` offscreen example and pixel baselines.
Milestone **M3** adds the facial feature stack — eyebrow-through-bangs stencil
overlay, screen-space/proxy bang shadows, `ContactShadows` integration with
facial self-shadow masking, optional POSM close-up shadows — composed by the
unified `AnimeFacePlugin` and covered by the `face_lab` three-tier degradation
example and baselines.
The frozen architecture and asset contracts live in
[`docs/architecture.md`](docs/architecture.md) and
[`docs/asset_spec.md`](docs/asset_spec.md); later milestones are described in
[`docs/plan.md`](docs/plan.md).

Contributor and agent rules live in [`AGENTS.md`](AGENTS.md), with detailed
conventions in [`docs/agents/`](docs/agents/).

## Requirements

- Rust toolchain **1.97.1+** (Bevy 0.20.1 MSRV; current local stable works)
- Git
- For GPU/offscreen tests: a wgpu-compatible GPU backend (D3D12/Vulkan on Windows)
- Blender 5.2 is only needed later for the optional offline asset scripts, not
  for library/CLI tests

## Presets

- `AnimePreset::GenshinClassic` — stylized ILM/Ramp shading, hard-edge
  highlights, face SDF shadows and ID-based outline colors.
- `AnimePreset::ZzzHybridPbr` — hybrid stylized PBR with packed Mix textures,
  MatCap array, stylized GGX/hair highlights and HSV outline shading.

Both presets share the core plugin and WESL/multi-pass infrastructure; the full
architecture and milestones are documented in [`docs/plan.md`](docs/plan.md).

## Workspace layout

```text
bevy_hoyo_npr          # root library crate + examples
crates/hoyo-npr-tools  # placeholder Rust CLI stub (SDF/texture tools in TOOL-01)
docs/plan.md           # architecture plan and roadmap
docs/architecture.md   # frozen module boundaries, material layout and render passes (FND-02)
docs/asset_spec.md     # frozen texture/glTF/golden fixture asset contract (FND-02)
scripts/check.ps1      # local verification script
```

The `refs/` directory is **local-only reference material** and is ignored by
git; no game-derived assets are committed to this repository.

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

## Verification

From the repository root (PowerShell):

```powershell
# Fast development check (fmt + cargo check --workspace --all-targets + lib tests)
.\scripts\check.ps1 -Fast

# Full CPU gate (fmt + clippy -D warnings + all workspace tests)
.\scripts\check.ps1

# GPU-only tests (ignored by the default CPU gate; offscreen rendering tests)
.\scripts\check.ps1 -Gpu
```

The default CPU gate intentionally does not repeat `cargo check`: `clippy
--all-targets --all-features` already type-checks every target.

## License and attribution

Licensed under either of **MIT OR Apache-2.0**, at your option (see
[`LICENSE-MIT`](LICENSE-MIT) and [`LICENSE-APACHE`](LICENSE-APACHE)).

The architecture and asset workflow take conceptual inspiration from the
community project [`PaoloESAN/gacha-setup`](https://github.com/PaoloESAN/gacha-setup)
and related Blender shader resources. That project is GPL-3.0 and contains
Blender `.blend` assets; **no code, shader graph assets, models or textures are
copied from it**, and this repository contains no game assets from HoYoverse or
any other game.
