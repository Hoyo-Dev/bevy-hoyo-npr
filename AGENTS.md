# AGENTS.md — bevy_hoyo_npr

Agent 与协作者的入口导航和硬规则。本仓库交付统一的 **Genshin Classic / ZZZ Hybrid PBR** 角色 NPR 渲染插件 `bevy_hoyo_npr`，以及离线资产工具 crate `crates/hoyo-npr-tools`。架构与路线图见 [`docs/plan.md`](docs/plan.md)。

## 核心硬规则

- **引擎与工具链**：Bevy 使用 `bevy = "0.20.1"`（caret `>=0.20.1, <0.21`，`0.20.1` 为最低验证版本，见 `Cargo.toml` 与 `src/lib.rs::ENGINE_VERSION`），Rust edition 2024，MSRV **1.97.1**。不要升高最低验证版本或引入不兼容改动。
- **库最小 features**：根库 `bevy` 依赖保持 `default-features = false`，只启用 `std`、`async_executor`、`bevy_log`、`bevy_asset`、`bevy_pbr`、`bevy_gltf`；默认 features 为空。普通依赖树中不得出现 `bevy_winit`、`bevy_audio`、`bevy_ui`。仅 dev-dependencies 可启用 `3d` 及 `wesl`/`naga`；可选功能仅 `skein`、`dev`。
- **依赖变更**：原则上不改动根 `Cargo.toml` / `Cargo.lock`；确需新增或调整依赖时，由对应的里程碑集成 issue 统一合入。
- **本地验证三档**（统一入口 `scripts/check.ps1`，PowerShell，仓库根目录执行）：
  - `.\scripts\check.ps1 -Fast`：快速开发检查（`cargo fmt --all -- --check`、`cargo check --workspace --all-targets`、`cargo test --workspace --lib`）。
  - `.\scripts\check.ps1`：默认全量 CPU 门禁（fmt + `cargo clippy --workspace --all-targets --all-features -- -D warnings` + `cargo test --workspace --all-features`）。clippy 已覆盖所有 target 的类型检查，不再单独 `cargo check`。
  - `.\scripts\check.ps1 -Gpu`：仅运行带 `#[ignore]` 的 GPU/离屏渲染测试；涉及离屏渲染的 issue 除默认档外还必须跑这一档。默认 CPU 门禁不重复 GPU 测试。
  - 合并前必须通过默认全量 CPU 门禁；**全量检查同一时间只允许一个 worker 运行**。`-Fast` 与 `-Gpu` 不能同时使用。
  - CI（`.github/workflows/ci.yml`）在 Ubuntu 上运行 fmt、`cargo check --lib`、clippy 与全量测试；本地门禁是合并前的主闸口。
- **Git、合并与推送**：
  - 所有 git 操作前设置 `$env:GIT_EDITOR='true'`；提交用 `-m`，合并/rebase 用 `--no-edit`。
  - 一处 worktree 只做一个 issue，分支建议 `feat/<编号小写>`（如 `feat/fnd-02`、`feat/mat-01`），不混入无关改动。
  - 合并推送在本地完成：先 `git fetch origin main`，再 `git merge --no-edit origin/main`（确保基于最新 `main` 且可 fast-forward），通过门禁并核对 `git status` / `git diff --cached --name-only` 后执行 `git push origin HEAD:main`，最后同步本地主检出：`git -C C:\Users\tyc\code\bevy-hoyo-npr pull --ff-only origin main`。
- **禁止入库的内容**：严禁提交 `refs/`（仅本地参考素材）、任何 `*.blend`、`tests/output/`、`screenshots/` 或临时文件；这些路径已在 `.gitignore` 中忽略，提交前仍须人工核对暂存区。
- **许可与来源**：代码采用 **MIT OR Apache-2.0** 双许可。不得复制 GPL 代码、着色器图资产、模型或贴图，也不得提交任何 HoYoverse 或其他游戏的原始资产；`PaoloESAN/gacha-setup` 等社区资料仅作概念参考（见 `README.md`）。
- **如实报告验证状态**：本机缺少 GPU、Blender 5.2 或 Web/Mobile/Metal 环境时，在 issue 收尾评论与汇报中明确标注“需另行验证”，不得虚报通过。

## 文档导航

- [`docs/agents/issue-tracker.md`](docs/agents/issue-tracker.md)：GitHub Issue / Epic 跟踪、依赖核对、波次排期、收尾验收与状态同步。
- [`docs/agents/domain.md`](docs/agents/domain.md)：探索代码前应阅读的领域文档与术语约定。
- [`docs/plan.md`](docs/plan.md)：架构方案、双预设设计与里程碑背景。
- `docs/architecture.md`、`docs/asset_spec.md`：由 FND-02 冻结的模块边界与资产规范；落地后再按其中的类型、字段与路径实现。
