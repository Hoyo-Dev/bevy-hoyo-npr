# bevy_hoyo_npr

Unified **Genshin Classic** / **ZZZ Hybrid PBR** NPR character rendering plugin for **Bevy 0.20** (pinned to `=0.20.1`).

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
[`docs/architecture.md`](docs/architecture.md) and
[`docs/asset_spec.md`](docs/asset_spec.md); design background and roadmap are
in [`docs/plan.md`](docs/plan.md). Release readiness, CI GPU runner options and
known limitations are tracked in
[`docs/release_checklist.md`](docs/release_checklist.md).

Contributor and agent rules live in [`AGENTS.md`](AGENTS.md), with detailed
conventions in [`docs/agents/`](docs/agents/).

## Requirements

- Rust toolchain **1.97.1+** (Bevy 0.20.1 MSRV; current local stable works)
- Git
- For GPU/offscreen tests: a wgpu-compatible GPU backend (D3D12/Vulkan on
  Windows)
- Blender 5.2 is only needed for the optional offline smooth-normal bake
  scripts, not for library/CLI tests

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

- [`docs/architecture.md`](docs/architecture.md) — frozen module ownership,
  material/plugin interfaces, render-stage order, quality matrix and feature
  flags.
- [`docs/asset_spec.md`](docs/asset_spec.md) — texture/glTF/Golden fixture
  asset contract, `_SMOOTH_NORMAL` encoding and `.meta` conventions.
- [`docs/quality_tiers.md`](docs/quality_tiers.md) — `AnimeQualityPreset`
  matrix, `AnimeQualityFeatures` query API and per-module fallback switches.
- [`docs/skein.md`](docs/skein.md) — glTF `extras.skein` / `BEVY_skein`
  component injection and the registered Reflect type paths.
- [`docs/release_checklist.md`](docs/release_checklist.md) — release gate,
  CI offscreen GPU runner plan, verified platforms and known limitations.
- [`crates/hoyo-npr-tools/README.md`](crates/hoyo-npr-tools/README.md) —
  `hoyo-npr-tools` CLI (`sdf-build`, `texture-check`, `texture-pack`).
- [`tools/blender/README.md`](tools/blender/README.md) — Blender 5.2 headless
  smooth-normal bake script and self-test (requires a Blender 5.2 environment
  to verify).
- [`tests/README.md`](tests/README.md) — headless offscreen fixture, GPU test
  inventory and platform verification notes.

Offline asset tooling quick commands (also see
[`crates/hoyo-npr-tools/README.md`](crates/hoyo-npr-tools/README.md)):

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
- **6-slot budget and bindless** — `AnimeCharacterMaterial` stays at 6 texture
  and 6 sampler slots; bindless and forced non-bindless paths are covered by
  `tests/bindless_regression.rs`.
- **Three-tier quality policy** — `AnimeQualityPreset::{PcHigh, MobileMedium,
  WebLow}` with `AnimeQualityFeatures`, documented in
  [`docs/quality_tiers.md`](docs/quality_tiers.md) and demonstrated by
  `examples/quality_tiers.rs` / `tests/quality_tiers.rs`.
- **Offline tools** — `crates/hoyo-npr-tools` provides `sdf-build`,
  `texture-check` and `texture-pack`; `tools/blender/` contains the optional
  Blender 5.2 smooth-normal bake script (requires Blender 5.2 to verify).
- **`skein` and Look-Dev** — the `skein` feature installs `SkeinPlugin`
  (`handle_brp = false`) for `extras.skein` / `BEVY_skein` injection; the `dev`
  feature compiles the Look-Dev panel (`examples/lookdev.rs`).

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
[`docs/release_checklist.md`](docs/release_checklist.md) for the release
verification record and platform limitations.

## License and attribution

Licensed under either of **MIT OR Apache-2.0**, at your option (see
[`LICENSE-MIT`](LICENSE-MIT) and [`LICENSE-APACHE`](LICENSE-APACHE)).

The architecture and asset workflow take conceptual inspiration from the
community project [`PaoloESAN/gacha-setup`](https://github.com/PaoloESAN/gacha-setup)
and related Blender shader resources. That project is GPL-3.0 and contains
Blender `.blend` assets; **no code, shader graph assets, models or textures are
copied from it** (zero GPL code, zero game original assets), and this
repository contains no game assets from HoYoverse or any other game. `refs/` is
local-only reference material and is never committed.
