# Domain Docs

说明 agent 在探索本仓库代码前应阅读哪些领域文档，以及如何使用其中的术语。

## Before exploring, read these

- **`docs/plan.md`**：架构方案、双预设（`GenshinClassic` / `ZzzHybridPbr`）设计与里程碑背景，始终存在，先读相关章节。
- **`docs/architecture.md`**：由 FND-02 冻结的模块边界、贴图槽与 `ChannelSwizzle`、材质字段与预设键、质量分级等；落地后按其中定义实现。
- **`docs/asset_spec.md`**：由 FND-02 冻结的资产规范（glTF `_SMOOTH_NORMAL` / extras / `bevy_skein` 约定、贴图色彩空间与 `.meta`、合成夹具契约等）。
- **`docs/adr/`**：若存在，阅读涉及当前工作区域的 ADR。
- **`GLOSSARY.md`**（仓库根目录，若存在）：领域术语表。

若上述某个文件尚不存在，**静默继续**，不要因此停工或主动要求创建；领域文档由对应 issue（如 FND-02）按计划落地。

## File structure

单上下文仓库：

```text
/
├── AGENTS.md
├── GLOSSARY.md                 ← 若已建立
├── docs/
│   ├── plan.md
│   ├── architecture.md         ← FND-02
│   ├── asset_spec.md           ← FND-02
│   ├── adr/                    ← 若已建立
│   └── agents/
│       ├── issue-tracker.md
│       └── domain.md
├── src/                        ← bevy_hoyo_npr 库
└── crates/hoyo-npr-tools/      ← 离线资产工具
```

## Use the repo's vocabulary

在 issue 标题、收尾评论、重构提案、测试名与文档中，使用规范已经确定的术语与名称：

- crate 名：库为 `bevy_hoyo_npr`，CLI 为 `hoyo-npr-tools`（不要写成 `bevy_hoyo_npr_tools`）。
- 预设与组件：`AnimePreset::GenshinClassic` / `AnimePreset::ZzzHybridPbr`、`AnimePresetKey`、`AnimeOutline`、`AnimeEyebrowOverlay`、`AnimeHairPart`、`AnimeOutlineSettings`；新增名称以 `docs/architecture.md` 为准。
- 资产约定：glTF 自定义顶点属性 `_SMOOTH_NORMAL`、面部 SDF 贴图、Ramp LUT、`LightMap` / `Mix0` / `Mix1` 等通道名以 `docs/asset_spec.md` 为准。

不要自造与文档冲突的同义词。如果需要的概念在文档中不存在，先判断是否在发明项目不用的说法；确属规范缺口时，在 issue 评论或协调汇报中提出，由对应 issue/评审补充文档。

## Flag ADR conflicts

若本次输出与既有 `docs/architecture.md`、`docs/asset_spec.md` 或 `docs/adr/` 中的决定冲突，显式指出而不是静默覆盖，例如：

> _与 `docs/architecture.md` 中冻结的 6 贴图槽预算冲突，但值得重新评估，因为……_
