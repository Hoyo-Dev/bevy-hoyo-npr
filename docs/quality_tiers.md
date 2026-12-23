# 三档质量分级、降级开关与验证状态（PERF-02）

本文汇总 `AnimeQualityPreset` 的三档质量矩阵、统一查询 API、相机侧降级开关、
`examples/quality_tiers.rs` 的用法以及当前平台验证状态。唯一规范来源为
[`architecture.md`](architecture.md) §6.2；代码策略位于 `src/config.rs`。

## 1. 三档质量矩阵

| 特性 / 开关 | `PcHigh` | `MobileMedium` | `WebLow` |
| --- | --- | --- | --- |
| `Msaa` | `Off` | `Off` | `Off` |
| `Tonemapping` | `Linear` | `Linear` | `Linear` |
| `DepthPrepass` | 开 | 开 | 关 |
| `NormalPrepass` | 开 | 开 | 关 |
| 屏幕空间深度边缘光 | 开 | 开 | 关 |
| `HairMaskPass`（`R8Unorm`） | 开 | 关 | 关 |
| 屏幕空间刘海阴影 | 开 | 关 | 关 |
| `AnimeHairShadowProxy` 代理发影 | 开（有代理网格时） | 开（有代理网格时） | 关 |
| `EyebrowOverlayPass`（独立 Depth-Stencil） | 开 | 关 | 关 |
| `ContactShadows` | 开 | 开 | 关 |
| POSM（`CharacterCloseupShadowPlugin`） | 开 | 关 | 关 |
| LogC LUT 后处理 | 开（有 LUT 句柄时） | 开（有 LUT 句柄时） | 关 |
| `AnimeOutlinePhase` | 开（完整 FOV/深度等宽） | 开（完整） | 开（基础描边，固定顶点权重） |
| `matcap_array`（`HAS_MATCAP_ARRAY`） | 开 | 开 | 关（着色回退中性 MatCap `[1,1,1]`） |
| Bindless | 开 | 开 | 关（CPU/非 bindless 路径） |
| 主材质双预设（Genshin / ZZZ） | 开 | 开 | 开 |

`AnimeQualityPreset` 同时是插件默认插入的全局 `Resource`（默认 `PcHigh`）和可挂在
`Camera3d` 上的同名组件；相机组件优先于全局 `Resource`。每个 `AnimeCameraPreset`
bool 只能在此基础上进一步关闭特性，不能越过质量档开启（取交集）。

## 2. 统一查询 API（`src/config.rs`）

```rust
use bevy_hoyo_npr::{AnimeCameraPreset, AnimeQualityFeatures, AnimeQualityPreset};

let features: AnimeQualityFeatures = AnimeQualityPreset::MobileMedium.features();
assert!(!features.screen_space_hair_shadow);
assert!(features.hair_shadow_proxy);

let camera = AnimeCameraPreset {
    enable_hair_shadow: false,
    ..AnimeCameraPreset::default()
};
let effective = features.effective_with(&camera);
assert!(!effective.hair_shadow_proxy);
// 等价简写：
let same = AnimeQualityPreset::MobileMedium.effective_with(&camera);
assert_eq!(effective, same);
```

`AnimeQualityFeatures` 逐项覆盖 §6.2 的全部行：

| 字段 | 语义 |
| --- | --- |
| `msaa_off` / `tonemapping_linear` | 相机基线强制 `Msaa::Off` / `Tonemapping::Linear` |
| `depth_prepass` / `normal_prepass` | 内置 prepass 挂载 |
| `depth_edge_light` | 主材质屏幕空间深度边缘光 |
| `hair_mask_pass` / `screen_space_hair_shadow` | `HairMaskPass` 与主材质刘海阴影采样（同一质量条件） |
| `hair_shadow_proxy` | `AnimeHairShadowProxy` 正片叠底代理阴影 Pass |
| `eyebrow_overlay` | 独立 Depth-Stencil `EyebrowOverlayPass` |
| `contact_shadows` | Bevy `ContactShadows` 与灯光 `contact_shadows_enabled` |
| `character_posm` | 可选 `CharacterCloseupShadowPlugin`（POSM） |
| `logc_lut` | `LogcLutPass`（运行时还要求 `Some(logc_lut)` 句柄与线性 Tonemapping） |
| `outline` / `outline_full_fov` | 描边总开关 / 完整 FOV 等宽描边路径（`WebLow` 仅保留基础描边） |
| `matcap_array` | `HAS_MATCAP_ARRAY`；`WebLow` 为 `false`，应用层不绑定 MatCap 数组时着色回退 `[1,1,1]` |
| `bindless` | Bindless 路径档位许可（仍需设备能力满足） |
| `dual_preset` | 主材质双预设 |

`effective_with` 只与 `AnimeCameraPreset` 的 bool 开关取交集：`enable_hair_shadow`
是屏幕空间遮罩与代理发影的总开关，因此 `MobileMedium` 在相机开关为 `true` 时保留
`hair_shadow_proxy`，同时屏幕空间 `hair_mask_pass` / `screen_space_hair_shadow`
恒为 `false`；`Msaa`、`Tonemapping`、prepass、MatCap、Bindless 与双预设不受相机
bool 影响。LogC LUT 的 `Some(logc_lut)` 句柄条件由 `logc_lut_plan` 在运行时检查。

现有便捷方法（`supports_prepass`、`supports_depth_edge_light`、`supports_hair_shadow`、
`supports_hair_mask_pass`、`supports_hair_shadow_proxy`、`supports_eyebrow_overlay`、
`supports_outline`、`supports_full_outline`、`supports_contact_shadows`、
`supports_character_posm`、`supports_logc_lut`、`supports_matcap_array`、
`supports_bindless`、`supports_dual_preset`）均直接委托给 `features()`，保证单一事实来源。

### 各子模块降级开关核对

- `src/outline/edge_light.rs`：`quality_capabilities` / `apply_quality_intersection` 与
  矩阵一致，`ANIME_MSAA_CONFLICT` 继续自动关闭依赖 prepass 采样的边缘光与发影。
- `src/face/hair_shadow.rs`：`quality_supports_hair_shadow_proxy` 与 `hair_shadow_plan`
  与矩阵一致（`MobileMedium` 仅代理发影）。
- `src/face/eyebrow_overlay.rs`：`extract_eyebrow_overlay_phases` 已接入质量档门控，
  `MobileMedium` / `WebLow` 不再排队眉眼 Pass。
- `src/face/contact_shadow.rs`、`src/face/posm.rs`、`src/post/logc_lut.rs`：
  `contact_shadow_plan`、`character_posm_plan`、`logc_lut_plan` 与矩阵一致。
- `src/material/key.rs`：`quality_supports_bindless` / `select_bindless_path` 与矩阵一致。

## 3. `examples/quality_tiers.rs` 用法

示例默认无窗口离屏渲染 256×256 场景（Genshin Classic / ZZZ Hybrid PBR 双角色、
描边、面部遮罩/眉眼/发影、`ContactShadows`、POSM 与 LogC LUT），分别以
`PcHigh`、`MobileMedium`、`WebLow` 输出：

- `m4_tier_high.png`
- `m4_tier_medium.png`
- `m4_tier_low.png`

```powershell
# 输出到 tests/output/（git-ignored）
cargo run --example quality_tiers -- --headless

# 写入 tests/baselines/（每张 < 32 KiB）
cargo run --example quality_tiers -- --update-baselines
```

对应回归测试为 `tests/quality_tiers.rs`：

- CPU 单测（默认门禁）：逐档逐特性断言 §6.2 矩阵、相机取交集规则、`MobileMedium`
  保留代理发影开关，并交叉核对各子模块质量门控。
- GPU 离屏测试（`#[ignore]`）：运行 `.\scripts\check.ps1 -Gpu`，渲染三档完整场景，
  断言无崩溃、零 wgpu validation error、运行时 Pass 计划与档位一致、区域均值匹配
  `tests/baselines/m4_tier_{high,medium,low}.png`，且三档输出可区分。

## 4. 平台与编译验证状态

| 项目 | 状态 |
| --- | --- |
| Windows / Vulkan / RTX 4090 | **已实测通过**：`m4_tier_{high,medium,low}.png` 已生成（每张 < 32 KiB），`.\scripts\check.ps1` 与 `.\scripts\check.ps1 -Gpu` 全量通过，三档输出可区分且零 wgpu validation error |
| Windows / DX12 | FND-03 历史实测离屏渲染通过；PERF-02 三档基线未单独在 DX12 生成 |
| `wasm32-unknown-unknown` 编译 | **未验证**：本机 `rustup target list --installed` 仅含 `aarch64-linux-android` 与 `x86_64-pc-windows-msvc`，未安装 `wasm32-unknown-unknown`（不擅自安装全局 target）。需在具备 wasm32 target 的环境/CI 执行 `cargo check --target wasm32-unknown-unknown --lib`，并在浏览器 WebGPU 运行时验证 |
| Web / WebGPU 实机 | **需另行验证**：需在具备 WebGPU 的浏览器中验证 `WebLow` 档位与非 bindless 回退路径 |
| Mobile（Android/iOS） | **需另行验证**：需实机验证 `MobileMedium` 与代理发影路径 |
| Metal | **需另行验证** |
| Blender 5.2 headless | **需另行验证**（TOOL-02 脚本自测） |

说明：本机缺少 `wasm32-unknown-unknown` 及 Web/Mobile/Metal 环境，因此上述项均如实
标记为未验证，不得视为通过。
