# 发布检查清单、CI 离屏 GPU 方案与已知限制（DOC-01）

本文是 `bevy_hoyo_npr` M0–M4 收口阶段的发布前核对表、CI 扩展方案与平台验证状态记录。架构与资产契约分别以 [`architecture.md`](architecture.md) 与 [`asset_spec.md`](asset_spec.md) 为准；三档质量矩阵见 [`quality_tiers.md`](quality_tiers.md)；`skein` Feature 见 [`skein.md`](skein.md)。

## 1. 发布前核对表

在合并/打 tag 前逐项确认（PowerShell，仓库根目录）：

### 1.1 版本、工具链与依赖树

- [ ] 根 `Cargo.toml` 的 `bevy` 为 `bevy = "0.20.1"`（caret `>=0.20.1, <0.21`，`0.20.1` 为最低验证版本；dev-dependencies 同步），`rust-version = "1.97.1"`，`edition = "2024"`，`license = "MIT OR Apache-2.0"`。
- [ ] 根与 `crates/hoyo-npr-tools/Cargo.toml` 的发布元数据齐全：`readme`、`repository`、`documentation`、`keywords`（`homepage` 与 `repository` 相同，按 Cargo 约定省略以免 `cargo::redundant_homepage` 警告）、`categories`（均为 crates.io 合法分类）、`[package.metadata.docs.rs]`（`all-features = true`；根另含 `rustdoc-args = ["--cfg", "docsrs"]`）。
- [ ] 可选依赖 `bevy_skein = "0.7.0"`、`bevy-inspector-egui = "0.38.0"` 均为合法 caret 版本，无 path/git 依赖。
- [ ] 根 `Cargo.toml` 的 `bevy` 依赖保持 `default-features = false`，仅启用 `std`、`async_executor`、`bevy_log`、`bevy_asset`、`bevy_pbr`、`bevy_gltf`。
- [ ] 根 features 仅 `default = []`、`skein`、`dev`。
- [ ] 普通库依赖树不含 `bevy_winit`、`bevy_audio`、`bevy_ui`：

  ```powershell
  cargo tree -p bevy_hoyo_npr --edges normal | Select-String -Pattern 'bevy_winit|bevy_audio|bevy_ui'
  # 期望：无任何匹配输出
  ```

- [ ] `Cargo.lock` 已提交且与 `Cargo.toml` 一致；未在本发布周期外引入未经评审的依赖变更。
- [ ] `src/lib.rs::ENGINE_VERSION == "0.20.1"`。

### 1.2 材质预算与资产规范

- [ ] `AnimeCharacterMaterial` 纹理槽位恒为 **6**、采样器槽位恒为 **6**（`base_color` / `normal` / `packed_map_a` / `packed_map_b` / `ramp_lut` / `matcap_array` + 6 采样器），无第 7 张材质纹理；`tests/wesl_compile.rs` 中槽位计数断言通过。
- [ ] bindless 与非 bindless 路径一致，`tests/bindless_regression.rs` 通过（GPU 档验证视觉输出；CPU 档验证选择逻辑）。
- [ ] Golden 夹具通过 `texture-check`（输出 `[]` 且退出码 `0`）：

  ```powershell
  cargo run -p hoyo-npr-tools -- texture-check --manifest assets/fixtures/golden/manifest.json
  # 期望 stdout 为 []，$LASTEXITCODE 为 0
  ```

- [ ] `assets/fixtures/golden/manifest.json` 的 schema v1 / SHA-256 / `.meta` 与贴图硬约束全部匹配。
- [ ] 真模型适配能力已覆盖并有测试：`DOUBLE_SIDED` 双面渲染与背面法线翻转（`tests/double_sided.rs`）、Genshin `256×20` 双行复制 Ramp 兼容（`tests/texture_diagnostics.rs`）、材质 alpha 模式 `alpha_mode`/`alpha_multiplier` 与 glTF `alphaMode`/`alphaCutoff` 转换（`tests/gltf_conversion.rs`、`tests/material_zzz.rs`）、`Face` 独立柔和阴影色 `face_shadow_day_tint`/`night_tint`、头发 `hair_shininess` 与描边色板 sRGB 转换辅助（`tests/material_genshin.rs`、`tests/hair_shadow.rs`、`tests/outline_styled.rs`）、`_SMOOTH_NORMAL` 平滑法线（`tests/smooth_normals.rs`）。
- [ ] 贴图化眉毛 overlay 与 `@builtin(front_facing)`/UV 转发、非均匀图集用例通过（`tests/eyebrow_overlay.rs`、`tests/wesl_compile.rs`、`tests/hair_shadow.rs`）。
- [ ] 未改动冻结的架构契约命名、绑定槽位与渲染阶段顺序；若有实现适配，已在对应 issue/ADR 记录（`DOUBLE_SIDED` 第 8 位仅管线特化、`alpha_mode` 等扩展见 `docs/asset_spec.md` §3.5.1/§3.8.1/§3.9.1 与 `docs/architecture.md` §3.2）。

### 1.3 合规与仓库卫生

- [ ] `git ls-files` 中**零** `refs/`、**零** `*.blend`、**零** `tests/output/`、**零** `screenshots/`、**零**未授权游戏原资产：

  ```powershell
  git ls-files | Select-String -Pattern 'refs/|\.blend$|tests/output/|screenshots/'
  # 期望：无任何匹配输出
  ```

- [ ] `git ls-files` 中无 `bevy_anime_char` / `raiden-health` 等旧项目名称残留。
- [ ] 许可文件 `LICENSE-MIT`、`LICENSE-APACHE` 在仓库根与 `crates/hoyo-npr-tools/` 均存在（子 crate 副本与根逐字节一致）；新增源码/脚本带 `MIT OR Apache-2.0`（或 SPDX 标识）。
- [ ] 无复制自 GPL 项目（如 `PaoloESAN/gacha-setup`）的代码、着色器图、模型或贴图；`PaoloESAN/gacha-setup` 仅作为概念参考。
- [ ] `refs/` 仍被 `.gitignore` 忽略且仅本地存在。
- [ ] 回归基线 `tests/baselines/*.png` 体积小巧可控（当前 10 张，合计约 74 KiB，单张均远小于 32 KiB 级别预算；M4 `m4_tier_*.png` 每张 < 32 KiB）。
- [ ] 待提交文件均为文档/源码/配置/合成夹具，无临时日志或构建产物。

### 1.4 文档与链接

- [ ] `README.md` 覆盖全部示例（`smoke`、`dual_preset`、`outline_lab`、`face_lab`、`quality_tiers`、`lookdev`、`gen_golden_fixtures`）、全部命令与三档验证命令。
- [ ] `README.md` 链接到 `docs/architecture.md`、`docs/asset_spec.md`、`docs/quality_tiers.md`、`docs/skein.md`、`docs/release_checklist.md`、`crates/hoyo-npr-tools/README.md`、`tools/blender/README.md`、`tests/README.md`。
- [ ] 所有 Markdown 相对链接指向真实存在的文件/锚点。
- [ ] `docs/architecture.md` 末尾验证状态已收口到 M0–M4 最终状态，并明确列出需另行验证的环境。

### 1.5 打包与发布候选检查（Wave 1A 元数据/包体裁剪）

- [ ] `cargo fmt --all -- --check` 退出码 `0`。
- [ ] 根包的 `exclude` 裁剪生效且运行时资产完整：

  ```powershell
  cargo package --list -p bevy_hoyo_npr --allow-dirty
  ```

  确认包含全部 11 个 `src/shaders/**/*.wesl`、`README.md`、`LICENSE-MIT`、`LICENSE-APACHE`、`assets/templates/`；不包含 `refs/`、`tests/`、`docs/`、`tools/`、`scripts/`、`examples/`、`assets/fixtures/`、`crates/`、`*.blend`、`*.glb`、`.github/`、`AGENTS.md`。`src/` 中无指向被排除目录的 `include_bytes!` / `include_str!` / `embedded_asset!`（全部 `embedded_asset!` 仅指向 `src/shaders/`）。
- [ ] 工具 crate 打包清单完整：

  ```powershell
  cargo package --list -p hoyo-npr-tools --allow-dirty
  ```

  确认包含 `LICENSE-MIT`、`LICENSE-APACHE`、`README.md`、`src/*.rs`。
- [ ] `cargo check --workspace` 通过，`bevy = "0.20.1"` 约束正常解析且 `Cargo.lock` 一致、无未评审依赖漂移。
- [ ] `cargo package -p bevy_hoyo_npr --allow-dirty` 与 `cargo package -p hoyo-npr-tools --allow-dirty` 打包校验通过（`examples/` 与 `assets/fixtures/` 已排除，不触发缺夹具编译）。
- [ ] 依次执行 `cargo publish --dry-run -p hoyo-npr-tools --allow-dirty` 与 `cargo publish --dry-run -p bevy_hoyo_npr --allow-dirty`，退出码 `0`，确认无缺失元数据/许可/链接错误。
- [ ] 外部消费者冒烟：在仓库外临时目录创建独立 crate，以打包产物（`.crate` 解包路径或 registry/path 依赖）依赖 `bevy_hoyo_npr`（默认 features，最小 `App` 注册 `AnimeCharacterPlugin` 的 `cargo check`/构建），确认发布包内 WESL 内嵌资源与 `assets/templates/` 可用；工具 crate 同样以独立临时 crate 依赖并运行 `info`/`texture-check` 冒烟。
- [ ] 发布包内链接检查：`crates/hoyo-npr-tools/README.md` 与 `src/lib.rs` 指向 `docs/asset_spec.md` / `docs/architecture.md` 的链接使用 GitHub 绝对 URL，不在包内相对路径失效。
- [ ] 本波（Wave 1A）不执行 `git tag`、GitHub Release、真实 `cargo publish` 或推送 `main`；待 Wave 2 统一合入并通过串行双门禁后由发布负责人执行。

### 1.6 本地门禁（串行执行；全量检查同一时间只允许一个 worker）

- [ ] 快速检查退出码 `0`：

  ```powershell
  .\scripts\check.ps1 -Fast
  ```

- [ ] 默认全量 CPU 门禁退出码 `0`（`fmt --check` + `clippy --workspace --all-targets --all-features -- -D warnings` + `cargo test --workspace --all-features`）：

  ```powershell
  .\scripts\check.ps1
  ```

- [ ] 全量 GPU 离屏回归退出码 `0`，覆盖 M1/M2/M3/M4 全部基线与离屏测试，且零 wgpu validation error：

  ```powershell
  .\scripts\check.ps1 -Gpu
  ```

- [ ] GPU 档至少包含：`offscreen_smoke`、`dual_preset_baseline`、`outline_lab_baseline`、`face_lab_baseline`、`quality_tiers`（GPU 部分）、`bindless_regression`（GPU 部分）、`logc_lut`、`contact_shadows`、`posm`、`eyebrow_overlay`、`hair_shadow`、`depth_edge_light`、`outline_phase`、`outline_styled`、`material_*`、`multiphase_probe`、`face_sdf` 等带 `#[ignore]` 的离屏测试。
- [ ] 合并前核对 `git status` 与 `git diff --cached --name-only`，确认零 `refs/` / `*.blend` / `tests/output/` / `screenshots/`。
- [ ] 提交、同步并推送 `origin/main`，随后同步本地主检出。

### 1.7 发布后/收尾

- [ ] 记录本次发布的 commit SHA（含 `c47d38f` 之后的 Wave 1A/1B 提交）、门禁命令与退出结果、已修改文档清单。
- [ ] 在 issue 收尾评论中如实标注未验证平台（见第 3 节），不得虚报通过。
- [ ] Epic `#5`（M4）与 `#37`（DOC-01）由协调者核验后关闭；全部 5 个 Epic / 32 个 Issue 收口（v0.1.0 发布准备 Wave 1A/1B 与 Wave 2 串行双门禁另行跟踪）。

## 2. CI 离屏 GPU 测试方案

当前 `.github/workflows/ci.yml` 在 `ubuntu-latest` 上仅运行无 GPU 的 CPU 门禁（fmt、`cargo check --lib`、clippy、全量测试），**不运行** `#[ignore]` 的离屏 GPU 测试。本文档不修改现有默认 CI，避免在无 GPU 的托管 runner 上破坏或拖慢默认流水线。

### 2.1 方案 A（推荐）：独立、可选触发的 self-hosted Windows GPU runner job

在 `.github/workflows/ci.yml` 新增独立 job（或新建 `.github/workflows/gpu.yml`），与 `check` job 并行且互不阻塞：

```yaml
# 示例草案：仅在手动触发或带 `gpu` 标签的 PR 上运行；不要替换现有 check job。
name: GPU Offscreen

on:
  workflow_dispatch:
  pull_request:
    types: [labeled]

jobs:
  gpu-windows:
    if: github.event_name == 'workflow_dispatch' || github.event.label.name == 'gpu'
    runs-on: [self-hosted, windows, gpu, vulkan]  # 具备 Vulkan/D3D12 的 Windows 机器
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - uses: Swatinem/rust-cache@v2
      - name: GPU offscreen regression
        shell: pwsh
        run: .\scripts\check.ps1 -Gpu
```

要点：

- **独占串行**：GPU runner 同一时间只跑一个 GPU job（self-hosted runner 默认单 job 并发即可；也可用 `concurrency: { group: gpu-offscreen, cancel-in-progress: false }`）。
- **后端选择**：Windows 上默认 Vulkan；可用 `WGPU_BACKEND=dx12` 加一步额外矩阵验证 DX12 冒烟。
- **环境要求**：已安装 GPU 驱动、Vulkan runtime/D3D12、Rust 1.97.1+，无需窗口系统（测试全部无窗口离屏）。
- **安全**：self-hosted runner 不应直接对 fork PR 开放；使用 `workflow_dispatch` 或受信任标签/分支限制。
- **结论回传**：GPU job 失败不阻塞默认 CPU PR 检查，但发布前必须人工确认 GPU job 绿色（见第 1.5 节）。

### 2.2 方案 B：无 GPU runner 时的替代策略

若暂时无法提供 self-hosted GPU runner：

1. **默认 CI 保持纯 CPU**：现有 `ubuntu-latest` 流水线继续运行 `cargo test --workspace --all-features`，确保 `#[ignore]` GPU 测试不误入默认门禁。
2. **保留 WASM/跨平台编译 smoke（分步落地）**：在具备 target 的环境可增加非 GPU 的 `cargo check --target wasm32-unknown-unknown --lib`（需先安装 target；当前仓库默认 CI 未启用，避免破坏现状）。
3. **发布前本地 GPU 门禁**：在具备 GPU 的 Windows 开发机上由单个 worker 串行执行 `.\scripts\check.ps1` 与 `.\scripts\check.ps1 -Gpu`，并将命令、退出码、适配器/驱动信息记录到 release/issue 评论。
4. **第三方 GPU CI 服务**：可评估支持 Vulkan/D3D12 的托管 GPU runner，但需先验证其 wgpu 适配器枚举、离屏读回与稳定性；未验证前不替换现有方案。
5. **基线漂移防护**：即使没有 CI GPU job，也可在 CPU 门禁中保留基线文件存在性/尺寸检查与 `quality_tiers` 矩阵单测，确保质量策略逻辑不回退。

### 2.3 不推荐的改动

- 不要在无 GPU 的 `ubuntu-latest` 上运行 `-Gpu`（会因缺少图形适配器失败或选择软件回退后结果不稳定）。
- 不要把默认 `check` job 改成阻塞于 self-hosted GPU runner，避免外部贡献者 PR 长期排队。
- 不要修改 `.github/workflows/ci.yml` 去替换现有 CPU 门禁；GPU job 应作为可选增量 job 存在。

## 3. 平台验证状态与已知限制（实事求是）

### 3.1 已实测

| 项目 | 实测结论 |
| --- | --- |
| Windows 11 / Vulkan / NVIDIA GeForce RTX 4090 | 驱动 `610.88`；`Depth32FloatStencil8 = true`、`Depth24PlusStencil8 = true`；`StencilSupport::probe_render_device` 选择 `Depth32FloatStencil8`；主材质 bindless 启用且与强制非 bindless（`0/262144`）差异已覆盖验证 |
| 默认 GPU 门禁 | `.\scripts\check.ps1 -Gpu`（Vulkan、255 帧量级窗口无窗口离屏）全量通过，M1/M2/M3/M4 全部基线与离屏测试零 wgpu validation error |
| DX12 离屏冒烟 | 历史上 FND-03 在 `WGPU_BACKEND=dx12` 下离屏冒烟通过（adapter NVIDIA GeForce RTX 4090，driver `32.0.16.1088`）；PERF-02 的 `m4_tier_*` 基线未单独在 DX12 生成 |
| CPU 门禁 | `.\scripts\check.ps1` 全量通过（fmt + clippy `-D warnings` + `--all-features` 测试） |
| Golden 工具校验 | `cargo run -p hoyo-npr-tools -- texture-check --manifest assets/fixtures/golden/manifest.json` 输出 `[]` 且退出码 `0` |
| 依赖树约束 | `cargo tree -p bevy_hoyo_npr --edges normal` 中无 `bevy_winit` / `bevy_audio` / `bevy_ui` |

### 3.2 需另行验证（本机环境不具备，不得视为通过）

- **Blender 5.2 headless 平滑法线烘焙脚本**（`tools/blender/bake_smooth_normals.py` 与 `headless_selftest.py`）：本机无 Blender 5.2，也无可用 Python 环境，脚本仅完成静态核对；需在 Blender 5.2 环境运行 `blender --background --factory-startup --python tools/blender/headless_selftest.py` 验证。
- **`wasm32-unknown-unknown` 编译与 WebGPU 运行时**：本机未安装 wasm32 target（`rustup target list --installed` 仅含 `aarch64-linux-android` 与 `x86_64-pc-windows-msvc`），未执行 `cargo check --target wasm32-unknown-unknown --lib`；WebGPU 浏览器中的 `WebLow` 档、非 bindless 回退与 `ANIME_STENCIL_UNSUPPORTED` 路径均需在具备 WebGPU 的浏览器实机验证。
- **Android / iOS 移动端**：需实机验证 `MobileMedium`、代理发影路径与移动 GPU 后端（Vulkan/GLES/Metal）。
- **macOS / Metal**：需在 macOS 实机验证 Metal 后端、Depth-Stencil 能力探测与全部离屏基线。
- **无硬件软件回退后端**：未验证 lavapipe/llvmpipe/SwiftShader 等软件适配器下的行为、性能与像素容差；软件后端可能缺少某些 Depth-Stencil/纹理格式，预期触发 `ANIME_STENCIL_UNSUPPORTED` / `ANIME_MSAA_CONFLICT` 等降级诊断，但未实测。
- **DX12 下的 M4 基线与全量 `-Gpu` 回归**：仅验证过 DX12 离屏冒烟，M4 三档基线未在 DX12 生成与回归。

### 3.3 已知限制

- 当前 CI 无 GPU job（见第 2 节方案）；GPU 回归依赖本地/自托管 Windows GPU 环境。
- `web`/移动端质量档以 CPU 单测与逻辑门控覆盖，真实后端差异需按第 3.2 节另行验证。
- Blender 工具链为可选离线步骤，不参与库/CLI 测试与默认 CI。
- 回归基线在 Vulkan/RTX 4090 上生成；不同 GPU 后端的细微光栅化差异可能需要更大容差或重新生成基线，新后端首次接入时应按实际输出评估。

## 4. DOC-01 收尾验证记录

以下结果由 DOC-01（`#37`）在唯一 worker 串行门禁下实测记录（2026-12-23）：

- `cargo tree -p bevy_hoyo_npr --edges normal | Select-String -Pattern 'bevy_winit|bevy_audio|bevy_ui'`：无匹配（零违规）。
- `cargo run -p hoyo-npr-tools -- texture-check --manifest assets/fixtures/golden/manifest.json`：stdout `[]`，退出码 `0`。
- `.\scripts\check.ps1`：退出码 `0`（全量 CPU 门禁通过）。
- `.\scripts\check.ps1 -Gpu`：退出码 `0`，全部 M1/M2/M3/M4 GPU 基线与离屏测试通过，零 wgpu validation error。
- `git ls-files` 合规扫描：零 `refs/`、零 `*.blend`、零 `tests/output/`、零 `screenshots/`、零 `bevy_anime_char` / `raiden-health` 残留。
- `tests/baselines/`：10 张 PNG，合计约 74 KiB。

## 5. v0.1.0 发布准备 Wave 1A 验证记录

以下结果基于 `c47d38f` 之后的工作分支记录（2026-12-24，Wave 1A：元数据、许可文件、包体裁剪与 `bevy` 依赖约束；Wave 1B 的 `src/`、README、CHANGELOG 改动并行进行）：

- `cargo fmt --all -- --check`：退出码 `0`。
- `cargo check --workspace`：退出码 `0`，`bevy = "0.20.1"`（caret `>=0.20.1, <0.21`）解析到 `0.20.1`，`Cargo.lock` 无变化。
- `cargo package --list -p bevy_hoyo_npr --allow-dirty`：51 个文件，含全部 11 个 `.wesl`、`README.md`、`LICENSE-MIT`、`LICENSE-APACHE`、`assets/templates/`；无 `refs/`、`tests/`、`docs/`、`tools/`、`scripts/`、`examples/`、`assets/fixtures/`、`crates/`、`*.blend`、`*.glb`。`.crate` 约 966.1 KiB（压缩后约 220.4 KiB）。
- `cargo package --list -p hoyo-npr-tools --allow-dirty`：11 个文件，含 `LICENSE-MIT`、`LICENSE-APACHE`、`README.md`、`src/{lib,main,sdf,texture}.rs`；`.crate` 约 204.9 KiB（压缩后约 46.0 KiB）。
- 两个包现已省略与 `repository` 相同的 `homepage` 字段，`cargo package --list` 不再出现 `cargo::redundant_homepage` 警告。
- 未在本波执行：真实 `cargo publish`、`git tag`、GitHub Release、推送 `main`、全量 `-Gpu` 门禁（留待 Wave 2 串行执行）；外部消费者冒烟与 `cargo publish --dry-run` 列入第 1.5 节发布前检查项，尚未在本记录中声称通过。
