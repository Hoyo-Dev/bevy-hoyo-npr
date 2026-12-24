# Changelog

All notable changes to `bevy_hoyo_npr` are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - Unreleased

Initial release of the unified **Genshin Classic** / **ZZZ Hybrid PBR** NPR
character rendering plugin for Bevy 0.20 (`bevy = "0.20.1"`, caret
`>=0.20.1, <0.21`; `0.20.1` is the minimum verified version). The release
date is intentionally left as `Unreleased` until the release tag is cut.

### Added

- **M0 Foundation** — frozen module boundaries and asset contract, the
  deterministic synthetic Golden fixture (`assets/fixtures/golden/`) with
  manifest and `.meta` sidecars, embedded WESL shaders with the CPU compile
  matrix, ECS components/resources/configuration types, and the headless
  offscreen rendering fixture.
- **M1 Material** — dual-preset material pipeline: `AnimeCharacterPlugin`
  composition root, Golden manifest and glTF material conversion
  (`parse_gltf_document`, `convert_gltf_materials`), runtime texture
  diagnostics, both WESL shading paths (`GenshinClassic` and `ZzzHybridPbr`)
  and the `dual_preset` baseline.
- **M2 Outline** — constant-screen-width dual-preset outline phase
  (`AnimeOutlinePhase`, `AnimeOutline`, `AnimeOutlineSettings`) and the
  `AnimeCameraPreset` screen-space depth edge light, wired into
  `AnimeCharacterPlugin` by default, with the `outline_lab` example/baseline.
- **M3 Face & Shadows** — eyebrow-through-bangs stencil overlay, screen-space
  and proxy bang shadows, `ContactShadows` integration with facial self-shadow
  masking, optional POSM close-up shadows, composed by the unified
  `AnimeFacePlugin`, with `face_lab` degradation baselines.
- **M4 Post, Performance & Tools** — `AnimePostProcessPlugin` / `LogcLutPass`
  LogC LUT post-processing with CPU reference functions, 6-texture/6-sampler
  material budget with bindless and forced non-bindless paths, three-tier
  quality policy (`PcHigh` / `MobileMedium` / `WebLow` with
  `AnimeQualityFeatures`), offline `hoyo-npr-tools` CLI and optional Blender
  5.2 smooth-normal bake script, `skein` feature extras and the `dev` Look-Dev
  panel.
- **API additions** — `AnimeCharacterMaterial::double_sided` /
  `with_double_sided`; `outline_palette` with `with_outline_palette`,
  `with_outline_color`, `with_outline_palette_srgb` and
  `with_outline_palette_srgb_scaled` (plus `srgb_to_linear_*` /
  `outline_palette_darken` helpers); `AnimeMaterialConfig::hair_shininess`;
  `face_shadow_day_tint` / `face_shadow_night_tint`;
  `AnimeAlphaMode::{Opaque, Mask, Blend}` with `alpha_multiplier` and
  `with_alpha_mode` / `with_alpha_multiplier`; `AnimeEyebrowOverlaySettings`
  (`opacity`, `double_sided`); glTF/ZZZ tangent-space normal mapping
  (`zzz_decode_normal_sample` / `zzz_apply_normal_map`).
- **Crate documentation** — crate-level `//!` Quick Start and feature/platform
  documentation in `src/lib.rs`, a rewritten external-app Quick Start and full
  API guide in `README.md`, and this `CHANGELOG.md`.

### Changed

- Real-model acceptance fixes (`d073304`, `4200a3e`, `77b3cac`, `c47d38f`):
  - `d073304`: glTF `doubleSided` conversion and per-material double-sided
    pipeline key/culling/back-face normal flip; per-material outline palette
    builders and fixed outline color; Genshin `256×20` ramp compatibility.
  - `4200a3e`: depth-tested screen-space hair mask; `hair_shininess` and
    optional day/night `Face` shadow tints with CPU reference parity.
  - `77b3cac`: real-model alpha (`glTF alphaMode` / `alphaCutoff`,
    `AnimeAlphaMode`, `alpha_multiplier`), textured eyebrow overlay with
    opacity/double-sided settings and material inheritance, ZZZ normal-map
    perturbation with neutral-sample/fallback-tangent safeguards, automatic
    runtime `_SMOOTH_NORMAL` fallback for outline meshes.
  - `c47d38f`: forward vertex UV in the eyebrow overlay shader and support
    non-uniform eyebrow atlas layouts.
- Release-prep cleanup: fixed the `logc_lut` rustdoc intra-doc link and removed
  the redundant `Core3dSystems::PostProcess` membership on the LogC LUT system
  that triggered Bevy's `hierarchy contains redundant edge(s)` warning while
  preserving strict ordering before tonemapping; hid the internal
  `MultiphaseProbePlugin` surface from public API docs with `#[doc(hidden)]`
  while keeping `tests/multiphase_probe.rs` compiling; updated README links to
  absolute repository URLs for crates.io rendering.

### Known limitations

- Adding `AnimeCharacterPlugin` after `GltfPlugin` logs a duplicate
  `GltfLoader` registration warning on Bevy `0.20.1` because the plugin must
  register a loader carrying the `_SMOOTH_NORMAL` custom vertex attribute and
  Bevy exposes no API to mutate an already-registered loader. The new loader is
  active and `_SMOOTH_NORMAL` loading works; users can pre-configure
  `GltfPlugin::default().add_custom_vertex_attribute(...)` to avoid the warning.
- In `ZzzHybridPbr`, `AnimeDayNight.weight` only drives the optional `Face`
  shadow tint interpolation; ZZZ body/hair/metal ramp shading has no night
  rows. Use `LogcLutPass` or swap the ramp texture for global ZZZ night grading.
- The internal `MultiphaseProbePlugin` / probe phase types are test-only stage
  probes, not stable public API, and may move behind a feature flag or become
  `pub(crate)` in a future release.

### Verification and unverified platforms

- Verified locally: CPU gate (fmt, clippy `-D warnings`, all-feature tests) and
  the full offscreen GPU regression suite on Windows 11 + Vulkan (NVIDIA
  GeForce RTX 4090); `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps
  --all-features` and `cargo test --doc --all-features` pass with zero warnings.
- Needs separate verification (not claimed as passing): Web/WASM compile and
  WebGPU runtime, Android/iOS mobile backends, macOS/Metal, full M4 baseline
  regression on DX12, the uniform-buffer skinning path
  (`SKINS_USE_UNIFORM_BUFFERS`), and the optional Blender 5.2 smooth-normal bake
  script.

[0.1.0]: https://github.com/Hoyo-Dev/bevy-hoyo-npr/releases/tag/v0.1.0
