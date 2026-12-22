# Tests

## Headless offscreen rendering fixture

`tests/common/offscreen.rs` provides a reusable GPU test fixture built around a
windowless Bevy `App`:

- Renders 3D scenes to an `Image` via `RenderTarget::Image` and `Camera3d`.
- Uses only headless plugins (`RenderPlugin`, `PbrPlugin`, `CorePipelinePlugin`,
  `GltfPlugin`, `GizmoPlugin`, `AssetPlugin`, `ScheduleRunnerPlugin`, etc.).
  `WinitPlugin` and `WindowPlugin` are never added, no OS window is created and
  no event loop is started. Frames are advanced manually with `App::update`.
- Reads pixels back through Bevy's GPU readback `Readback` component, strips
  the 256-byte row padding, and exposes `CapturedImage` helpers for saving/loading
  PNGs and for region-mean color assertions with a tolerance.
- Records and prints the selected wgpu backend and adapter name (`adapter`
  field on `OffscreenApp`).

`tests/offscreen_smoke.rs` is the smoke test for the fixture. It is ignored by
the default CPU gate and runs with:

```powershell
.\scripts\check.ps1 -Gpu
```

It renders a bright red unlit cube on a blue clear color, verifies the center
and corner region colors within tolerance, saves `tests/output/offscreen_smoke.png`
(git-ignored via `/tests/output/`) and reloads the PNG to check the artifact.

## Local GPU verification (2026-12-23)

Environment: Windows, NVIDIA GeForce RTX 4090 (`DiscreteGpu`), Bevy 0.20.1 /
wgpu 30.0.2.

- Default run (`.\scripts\check.ps1 -Gpu`, no `WGPU_BACKEND` override):
  wgpu selected **Vulkan** (`vulkan`), adapter `NVIDIA GeForce RTX 4090`, driver
  `NVIDIA`; test passed in ~1.9 s.
- Forced D3D12 run (`$env:WGPU_BACKEND='dx12'; cargo test --workspace --all-features -- --ignored --nocapture`):
  wgpu selected **Dx12** (`dx12`), adapter `NVIDIA GeForce RTX 4090`, driver
  `32.0.16.1088`; test passed in ~4.1 s.
- Observed region 20x20 center means: background `[20, 60, 120]`, object
  `[255, 0, 0]` (expected `[20, 60, 120]` / `[255, 0, 0]`, tolerance 12.0).
- Output artifact: `tests/output/offscreen_smoke.png`.

Not verified in this environment: WebGPU/WASM, mobile, Metal and software
fallback adapters.
