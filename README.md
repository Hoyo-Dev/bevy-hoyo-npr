# bevy_hoyo_npr

Unified **Genshin Classic** / **ZZZ Hybrid PBR** NPR character rendering plugin for **Bevy 0.20** (pinned to `=0.20.1`).

Milestone **M1** is landing the dual-preset material pipeline: the workspace
provides the unified plugin composition root (`AnimeCharacterPlugin`), Golden
manifest/glTF material conversion, runtime texture diagnostics, both WESL shading
paths and an offscreen dual-preset baseline example. The frozen architecture and
asset contracts live in [`docs/architecture.md`](docs/architecture.md) and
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
