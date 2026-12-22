# Issue tracker: GitHub

本仓库的 Issue、Epic 与规格跟踪全部落在 GitHub Issues（`Hoyo-Dev/bevy-hoyo-npr`），统一使用 `gh` CLI 操作。在克隆目录内执行时 `gh` 会自动推断仓库；在仓库外执行时加 `-R Hoyo-Dev/bevy-hoyo-npr`。

## 常用操作

- **Create an issue**：`gh issue create --title "..." --body "..."`；多行正文用 heredoc 或 `--body-file`。
- **Read an issue**：`gh issue view <number> --json number,title,body,state,labels,assignees,comments`。
- **List issues**：`gh issue list --state all --json number,title,state,labels,comments --jq '[.[] | {number, title, state, labels: [.labels[].name], comments: [.comments[].body]}]'`，按需加 `--label` / `--state`。
- **Make an issue a sub-issue of a parent**：`gh issue create --parent <parent> ...`，或事后 `gh issue edit <parent> --add-sub-issue <child>`（`gh` 2.94+）；旧版 `gh` 用 `gh api --method POST repos/Hoyo-Dev/bevy-hoyo-npr/issues/<parent>/sub_issues -F sub_issue_id=<child-db-id>`（database id）。不支持 sub-issue 时在正文顶部写 `所属 Epic：#<parent>`。
- **Comment on an issue**：`gh issue comment <number> --body "..."`。
- **Apply / remove labels**：`gh issue edit <number> --add-label "..."` / `--remove-label "..."`。
- **Close**：`gh issue close <number> --comment "..."`。

## Epic 与子 Issue 结构

- **Epic（5 个）**：`#1` Epic 0 Foundation、`#2` M1、`#3` M2、`#4` M3、`#5` M4。Epic 同时带 `epic` 与对应 `epic:<slug>` 标签，正文包含里程碑目标与子任务表（列：Issue、编号、任务、波次、前置依赖）。
- **子 Issue（`#6–#37`）**：标题格式 `[<编号>] <任务>`，如 `[FND-02] 架构 ADR 与资产规范冻结`；带对应 `epic:<slug>` 标签。正文固定结构：`所属 Epic：#<n>`、`波次：**W<n>**`、`## 目标`、`## 前置依赖`、`## 验收标准`、`## 通用工程约束`。
- **Epic 标签对应**：
  - `epic:foundation` → Epic 0 `#1`（`FND-*`）
  - `epic:m1-material` → Epic 1 `#2`（`MAT-*`）
  - `epic:m2-outline` → Epic 2 `#3`（`OUT-*`）
  - `epic:m3-face-shadow` → Epic 3 `#4`（`FACE-*`）
  - `epic:m4-post-perf-tools` → Epic 4 `#5`（`POST-*` / `PERF-*` / `TOOL-*` / `DOC-*`）
- 其他普通标签（`bug`、`documentation`、`enhancement` 等）用于后续缺陷与改进类 issue；子任务必须保留其 `epic:<slug>` 标签。
- 变更范围、前置依赖或波次时，必须同步更新三处：Epic 正文子任务表、子 Issue 正文的 `波次` / `## 前置依赖`、以及（可选）GitHub 原生依赖边；不得只改其中一处。

## 依赖核对

依赖的事实来源是子 Issue 正文的 `## 前置依赖`（列 `#<n> (<编号>)`）。GitHub 原生 issue dependencies 是可选、UI 可见的补充，当前可能为空；两者不一致时以正文为准并补齐原生边。

- **登记原生依赖边**：`gh api --method POST repos/Hoyo-Dev/bevy-hoyo-npr/issues/<child>/dependencies/blocked_by -F issue_id=<blocker-db-id>`，其中 `<blocker-db-id>` 是阻塞者的数值 database id：`gh api repos/Hoyo-Dev/bevy-hoyo-npr/issues/<n> --jq .id`（不是 `#number`，也不是 `node_id`）。
- **查询依赖状态**：
  ```sh
  gh api repos/Hoyo-Dev/bevy-hoyo-npr/issues/<n> \
    --jq '{number, state, blocked_by: .issue_dependencies_summary.blocked_by, blocking: .issue_dependencies_summary.blocking}'
  ```
  以及 `gh issue view <n> --json body` 查看正文中的 `## 前置依赖`。
- **开工前核对**：逐个确认每个 blocker 已 `CLOSED`、其合并提交已进入 `origin/main`（查看 blocker 的收尾评论中的 commit SHA，或 `git log origin/main --oneline` 核对），且其交付的契约文档/接口已落地。任何 blocker 未关闭时不得开工，应汇报阻塞。
- **发现依赖问题**：若前置依赖无法满足、需要新增依赖或需调整波次，在 issue 评论中说明并上报协调者，不得静默跳过或假定已完成。

## 波次排期

- 波次 `W0–W14` 由各 Epic 正文子任务表定义。`W0` 由 `FND-01` 独占（已完成并推送首个 commit 到 `main`）；之后的波次仅在全部前置依赖关闭并合入 `main` 后开启。
- **每个 worktree 只处理一个 issue**，分支建议 `feat/<编号小写>`，默认使用 `opencode2`。同一波次中无依赖关系、且不改同一批文件/接口的 issue 可并行；但**全量 CPU 门禁同一时间只允许一个 worker 运行**，需要串行。
- **Frontier 查询**（按波次顺序推进）：列出目标 Epic 的 open 子 issue，过滤掉仍有开放 blocker（`blocked_by > 0`，或正文 `## 前置依赖` 中仍有未关闭项）或已被认领的 issue，按波次与编号取最先者。
  ```sh
  gh issue list -R Hoyo-Dev/bevy-hoyo-npr --state open --label epic:foundation \
    --json number,title,body,assignees
  ```
- **Claim（认领）**：`gh issue edit <n> --add-assignee @me`，作为该 issue 会话的第一次写操作；随后创建/进入独立 worktree 并按 `feat/<编号小写>` 建分支。
- **开工前阅读**：issue 正文（目标 / 验收标准 / 通用工程约束）、所属 Epic 正文、`docs/plan.md` 及已冻结的 `docs/architecture.md` / `docs/asset_spec.md`（若已存在）。
- **Resolve（收尾）**：先完成下方“收尾验收”，再 `gh issue comment <n> --body "..."` 记录交付证据，然后 `gh issue close <n>`；必要时在 Epic 中补充上下文指针。

## 收尾验收

1. 逐条对照 issue 正文的 `## 验收标准` 与 `## 通用工程约束`，确认全部满足或有明确的未验证说明。
2. 执行本地门禁：`.\scripts\check.ps1` 必须全绿；涉及离屏/GPU 渲染时另跑 `.\scripts\check.ps1 -Gpu`。
3. 核对暂存与工作区：`git status`、`git diff --cached --name-only`，确认零 `refs/`、零 `*.blend`、零 `tests/output/`、零 `screenshots/`、无临时文件。
4. 设置 `$env:GIT_EDITOR='true'`，提交用 `-m`；合并前 `git fetch origin main` + `git merge --no-edit origin/main`；推送 `git push origin HEAD:main`；同步本地主检出 `git -C C:\Users\tyc\code\bevy-hoyo-npr pull --ff-only origin main`。
5. 收尾评论至少包含：交付内容与文件、commit SHA、门禁命令与退出结果、已知限制或需另行验证的环境（如 Blender 5.2、Web/Mobile/Metal）。
6. 关闭 issue：`gh issue close <n> --comment "..."`；未经评审不得关闭 Epic，Epic 仅在其全部子 issue 关闭且里程碑验收通过后处理。

## 状态同步

- GitHub issue 的 `state`（open/closed）是进度的唯一事实来源；Epic 子任务表没有状态列，进度通过子 issue 状态推导：
  ```sh
  gh issue list -R Hoyo-Dev/bevy-hoyo-npr --state all --label epic:foundation \
    --json number,title,state,assignees
  ```
- 认领与收尾评论要写明 issue 编号对应的 commit SHA，便于后续 issue 核对依赖是否真正进入 `main`。
- 关闭 issue 后确认对应 Epic 标签未丢失；如交付中发现后续工作，另建带 `epic:<slug>` 标签的新 issue 并写清前置依赖，不要复用已关闭 issue 继续扩范围。
- 同一时间保持 `main` 与本地主检出同步；不在 `main` 上直接开发，所有改动经 `feat/*` 分支合入。

## Pull requests as a triage surface

**PRs as a request surface: no.** 本仓库以 GitHub Issues + Epic/波次驱动，不把外部 PR 当作需求入口。

## When a skill says "publish to the issue tracker"

Create a GitHub issue，并带上对应 `epic:<slug>` 标签、按子 Issue 正文模板填写。

## When a skill says "fetch the relevant ticket"

按上方 **Read an issue** 读取，并同时核对 `## 前置依赖` 与所属 Epic。
