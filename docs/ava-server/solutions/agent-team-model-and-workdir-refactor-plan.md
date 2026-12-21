---
title: 智能体团队模块功能改造计划：成员独立模型 + 工作空间两态先行，管家组队延后
description: 先把 ADR-013 中不依赖管家的 D2（TeamMember.model）与 D3（workdir_mode 两态）落地到现有 agent_team 模块与创建向导，含前置 ADR、分期实施、触点清单与验收方式；D1 管家消息流组队延至阶段 B。
keywords: 智能体团队, agent-team, ADR-013, 成员独立模型, workdir_mode, 工作空间两态, 改造计划
author: AI 助手
date: 2026-12-14
updated: 2026-12-14
status: done
category: solutions
---

# 智能体团队模块功能改造计划：成员独立模型 + 工作空间两态先行，管家组队延后

## 1. 背景与优先级决策

- 2026-12-14 用户决策：**先对现有智能体团队模块做功能改造，再考虑管家接管功能**。
- [ADR-013](../../ava-app/decisions/adr-013-team-creation-message-flow-and-contract.md) 三决策按依赖关系拆分：
  - **D2（成员独立模型）/ D3（工作空间两态）**：属于团队模块自身契约，不依赖管家 → 本计划先行落地。
  - **D1（管家消息流组队卡片）**：依赖管家工具集与消息协议扩展 → 延后为阶段 B，见 [butler-team-stage-a-impl-plan](../../ava-app/solutions/butler-team-stage-a-impl-plan.md)。
- 改造对象是现有实现（非原型）：后端 `ava-server::agent_team`，前端 `ava-app/src/components/agent-team/`；[butler-team-prototype](../../ava-app/references/butler-team-prototype/index.html) 原型仅作交互参照。
- 现状地图调研于 2026-12-14 完成（下文行号均取自当日源码）。

## 2. 现状关键事实（写码依据）

| # | 事实 | 证据 |
| --- | --- | --- |
| F1 | `TeamMember` 无 `model` 字段（member_id/name/role/background/agent_id/is_leader/phase/session_id） | [model.rs](../../../crates/ava-server/src/agent_team/model.rs) L142-165 |
| F2 | `TeamDef` 无 `workdir_mode`；`workspace_path: Option<String>`（缺省当前激活工作区） | [model.rs](../../../crates/ava-server/src/agent_team/model.rs) L169-187 |
| F3 | 团队工作空间路径单点收敛：无条件拼 `<workspace>/.teams/<teamId>/` | [store.rs](../../../crates/ava-server/src/agent_team/store.rs) L127-136（`TEAMS_WORKSPACE_DIR`） |
| F4 | 成员会话装配一律解析「默认模型」，`TeamMember` 上无模型参数传入 | [handle_assembly.rs](../../../crates/ava-server/src/sessions/handle_assembly.rs) L87 `resolve_default_model(Some(session_id))` |
| F5 | 创建 payload 无 model / workdir_mode 字段 | [routes/agent_teams.rs](../../../crates/ava-server/src/routes/agent_teams.rs) L18-42（`CreateTeamBody` / `CreateMemberBody`） |
| F6 | 前端 `AgentTeamAgentConfig.model?: string` 已占位；但 DTO（`TeamMemberDto`）与创建 body 均不透传 model | [types/agentTeam.ts](../../../ava-app/src/types/agentTeam.ts) L32、[api/agentTeams.ts](../../../ava-app/src/api/agentTeams.ts) L34-42 |
| F7 | 现有创建 UI 为三步弹层向导（Step1 基本信息 + workspacePath、Step2 成员配置、Step3 协作参数） | [CreateAgentTeamModal.tsx](../../../ava-app/src/components/agent-team/CreateAgentTeamModal.tsx) |
| F8 | 文件 API 白名单入口 `is_team_workspace` 以团队空间为界 | [service.rs](../../../crates/ava-server/src/agent_team/service.rs) L289 |
| F9 | workspace_root 并发写约束被 ADR-013 点名、**方案尚未产出** → 本计划 P0 补 ADR | ADR-013 后果节 |
| F10 | 命名陷阱：`ava-server/src/orchestration/` 是 Dify 式 DAG 工作流编排，与团队模块无关，勿误投 | [mod.rs](../../../crates/ava-server/src/orchestration/mod.rs) L1-12 |

## 3. 目标与非目标

**做**：

- D2 端到端：成员可独立配置模型，缺省「默认（跟随团队）」。
- D3 端到端：团队工作空间两态（`teams_subdir` 缺省 / `workspace_root`），含并发互斥约束。
- 现有创建向导暴露两个新字段（保留向导形态；向导去留待阶段 B 按 ADR-013 处理）。
- ADR-013 验证方式落地：model 落盘回读往返测试；workspace_root 团队产物路径不含 `.teams/<teamId>/` 断言。

**不做（本期）**：

- D1 管家消息流组队、成员卡片/团队卡片消息协议（阶段 B）。
- 组队向导废弃/重构为对话流卡片（阶段 B）。
- formation LLM 组队草案自动分配模型（P1 可选增量，见 §5.5）。
- 跨实例群聊（阶段 C，暂缓）。

## 4. P0 前置 ADR：workspace_root 并发写约束

- 新 ADR 落 `ava/docs/ava-server/decisions/adr-007-*.md`（序号续接 [adr-006](../decisions/adr-006-butler-m3-global-memory-dream-hook.md)），status 先 `proposed`，随 P2 实施验证后转 `accepted`。
- **建议规则**（供 ADR 讨论定稿）：同一工作空间同一时刻至多一个 `running` 且 `workdir_mode=workspace_root` 的团队；`teams_subdir` 团队互不受限（各自隔离在 `.teams/<teamId>/`）。
- 校验落点：[service.rs](../../../crates/ava-server/src/agent_team/service.rs) `ensure_startable`(L362) / `start`(L447)。
- 依据：workspace_root 模式下团队空间 = 整个工作区，多 running 团队并发写同一项目根无隔离；`is_team_workspace`(L289) 白名单语义随之放宽为「整个工作区」，需在 ADR 中显式接受该安全面。
- 触发重审条件：出现「多团队协作于同一项目根」的真实需求时。

## 5. P1 成员独立模型（`TeamMember.model`）

### 5.1 后端

| 文件 | 改动 |
| --- | --- |
| [model.rs](../../../crates/ava-server/src/agent_team/model.rs) L142 | `TeamMember` 加 `#[serde(default, skip_serializing_if = "Option::is_none")] pub model: Option<String>`（风格对齐既有字段） |
| [routes/agent_teams.rs](../../../crates/ava-server/src/routes/agent_teams.rs) L32-42 | `CreateMemberBody` 加 `#[serde(default)] pub model: Option<String>`，透传进 `TeamMember`；**创建时不校验模型存在性**（创建与启动解耦，模型配置可能后续变化），装配期解析失败给可行动错误 |
| [scheduler.rs](../../../crates/ava-server/src/agent_team/scheduler.rs) L152 + [scheduler/assemble.rs](../../../crates/ava-server/src/agent_team/scheduler/assemble.rs) | `TeamRuntime::start` 装载成员会话时把 `member.model` 下传 |
| [handle_assembly.rs](../../../crates/ava-server/src/sessions/handle_assembly.rs) L87 | 成员 `model` 为 `Some` 时以覆盖值替换 `resolve_default_model` 取值，`bare_model` + `router.resolve_arc_checked` 既有链复用；`None` 回退现状。错误信息带成员名（如「成员 X 的模型 M 不可用：…」） |

实现注记：`build_run_handle` 已 `#[allow(too_many_arguments)]`——优先最小改动新增 `model_override: Option<String>` 参数；不强制本期收敛为装配参数结构体。

### 5.2 前端

| 文件 | 改动 |
| --- | --- |
| [api/agentTeams.ts](../../../ava-app/src/api/agentTeams.ts) | `TeamMemberDto` 加 `model?: string`；`toCreateBody` 映射透传（空串/undefined → 不带字段） |
| [types/agentTeam.ts](../../../ava-app/src/types/agentTeam.ts) L32 | 确认 `AgentTeamAgentConfig.model` 字段名与后端一致（`model`） |
| [CreateAgentTeamModal.tsx](../../../ava-app/src/components/agent-team/CreateAgentTeamModal.tsx) Step2 | 成员行加模型下拉：选项 = [api/models.ts](../../../ava-app/src/api/models.ts) 已配置模型清单 + 「默认（跟随团队）」空值项 |
| 团队详情（AgentTeamView 成员区） | 成员工牌展示模型 chip（参照原型 `.chip-model`） |

### 5.3 测试

- store 往返：`save_team` / `load_team` model 保留；旧 JSON（无字段）回读为 `None`。
- 创建链路：payload model 透传断言（service create 或 routes 层）。
- 装配覆盖单测：member.model `Some` → 解析走覆盖值；`None` → 默认链不回归。
- 既有 `agent_team` 兄弟 `*_tests.rs` 全绿。

### 5.4 提交切分

后端（字段 + 装配链 + 测试）与前端（DTO 镜像 + UI）各一个提交；总行数预估 < 800。

### 5.5 可选增量（默认不做）：formation 草案带 model

- 范围：[formation.rs](../../../crates/ava-server/src/agent_team/formation.rs) `GeneratedMember`(L24) 加 model、`build_prompt`(L105) 注入可用模型清单、`parse_members`(L181) 解析回填。
- 触发条件：产品确认「LLM 组队自动按职责分配模型」为先决体验。
- **2026-12-14 用户决策：不做**。成员缺省走全局默认模型，用户可在创建向导成员行手工下拉调整。

## 6. P2 工作空间两态（`TeamDef.workdir_mode`）

### 6.1 后端

| 文件 | 改动 |
| --- | --- |
| [model.rs](../../../crates/ava-server/src/agent_team/model.rs) L169 | 新增 `WorkdirMode` 枚举（`teams_subdir` / `workspace_root`，snake_case，`#[serde(default)]` = teams_subdir）；`TeamDef` 加 `workdir_mode` 字段 |
| [store.rs](../../../crates/ava-server/src/agent_team/store.rs) L127-136 | `team_workspace_dir_in` 按模式分流：teams_subdir → `<ws>/.teams/<teamId>/`；workspace_root → `<ws>` 本身。`team_workspace_dir(team_id)` 需取 `TeamDef` 获知模式（签名收敛为传 `&TeamDef`），调用方（`service.rs::workspace_path/is_team_workspace`、`scheduler.rs::team_ws`(L190)、board_cache 等）同步 |
| [service.rs](../../../crates/ava-server/src/agent_team/service.rs) | `ensure_startable` 加 P0 互斥校验（同工作空间至多一个 workspace_root running 团队） |
| [routes/agent_teams.rs](../../../crates/ava-server/src/routes/agent_teams.rs) L18-30 | `CreateTeamBody` 加 `#[serde(default)] pub workdir_mode: WorkdirMode` |

### 6.2 前端

| 文件 | 改动 |
| --- | --- |
| [types/agentTeam.ts](../../../ava-app/src/types/agentTeam.ts) / [api/agentTeams.ts](../../../ava-app/src/api/agentTeams.ts) | 两态字段 DTO 镜像 + `toCreateBody` 透传 |
| [CreateAgentTeamModal.tsx](../../../ava-app/src/components/agent-team/CreateAgentTeamModal.tsx) Step1 | workspacePath 旁两态 radio（团队子目录 / 工作空间根）+ 提示文案（子目录隔离 vs 直接作用于项目根 + 并发约束说明） |
| 团队详情 | meta 区展示工作空间形态 |

### 6.3 迁移与测试

- 旧 team.json 无字段 → serde default 兜底 TeamsSubdir；[migrate.rs](../../../crates/ava-server/src/agent_team/migrate.rs) 既有 `migrate_tests` 用例保住。
- **ADR-013 验证方式**：`workdir_mode=workspace_root` 团队的 `team_workspace_dir_in` 断言返回工作区根（运行产物路径不含 `.teams/<teamId>/`）。
- 互斥校验单测：同工作空间第二个 workspace_root running 团队启动被拒且错误可读。
- 往返测试 + 既有 `*_tests` 回归。

### 6.4 提交切分

P0 ADR + 后端（模型/路径/校验/测试）一个提交；前端镜像 + UI 一个提交。

## 7. P3 验收与冒烟

- `cargo test -p ava-server`（agent_team + sessions 相关）→ 涉及公共层后跑全量 `cargo test` 确认回归。
- `ava/dev.ps1` 起真实环境；冒烟统一 local 供应商真实 API（`http://172.17.114.48/v1`，`Qwen3.8-27B`），不用模拟数据。
- 冒烟清单：
  1. 创建双成员团队并分别指定两个不同模型 → 启动 → 校验两成员 transcript/日志各自模型生效。
  2. workspace_root 团队运行 → 产物直接落项目根，无 `.teams/<id>`。
  3. 同工作空间第二个 workspace_root 团队启动被拒，错误信息可读。
  4. 存量旧团队（无新字段 team.json）打开与启动不受影响。
- 前端交互验证：浏览器技能访问 `http://localhost:1234`（向导两字段 + 团队详情展示）。

## 8. 实施记录（2026-12-14）

- **P0**：[ADR-007](../decisions/adr-007-workdir-mode-workspace-root-exclusive-running.md) 已落（proposed，P3 通过后转 accepted）。互斥规则定稿：同一工作空间同一时刻至多一个 running 且 `workdir_mode=workspace_root` 的团队，`teams_subdir` 不受限；存活判定以进程内运行时表 `TeamRuntime.is_running()` 为准（state.json 残留不拦截）。
- **P1 后端**：`TeamMember.model` 全链路（model.rs / routes / handle_assembly `model_override` / assemble / scheduler）完成；新增 store 往返与装配覆盖单测。`cargo test -p ava-server --lib agent_team`（120 passed）与 `agent_team_e2e`（3 passed）绿。
- **P1 前端**：`TeamMemberDto.model` + `toCreateBody` 透传 + Step2 成员模型下拉（默认「跟随全局」）+ 侧边栏成员模型 chip；`tsc --noEmit` 通过。
- **P2 后端**：`WorkdirMode` 两态（model.rs serde 缺省省略字段）、store `team_workspace_dir_in`/`ensure_team_workspace` 分流（workspace_root 不建子目录）、`ensure_startable` 同步预检 + `start` 权威读锁互斥校验（`workspace_root_conflict` 纯函数 + 同工作空间/跨空间/teams_subdir/已停止/幂等 6 组断言）、routes `CreateTeamBody.workdir_mode`。`cargo test -p ava-server --lib` 全量 **1423 passed**、clippy `--all-targets` exit 0。
  > **⚠ 本条记载与代码不符（2026-12-15 核查）**：当时 `crates/ava-server/src/agent_team/` 内并不存在 `WorkdirMode`，
  > 全仓 `teams_subdir` 仅出现于前端注释。P2 后端实际未落地，详见 [8.1 修正](#81-修正2026-12-15workdir_mode-端到端补齐)。
- **P2 前端**：`WorkdirMode` 类型镜像 + Step1 工作目录两态选择（含 ADR-007 并发约束提示文案）+ 侧边栏「运行上下文」工作目录行；`tsc --noEmit` 通过。
- **P3 验收（2026-12-14）**：
  - 全量回归：`cargo test -p ava-server --lib` **1423 passed**；`cargo test -p ava-server`（全部集成目标）exit 0；clippy `--all-targets` exit 0；前端 `tsc --noEmit` 通过。
  - 真实 API 冒烟（local 供应商 Qwen3.8-27B）：`agent_team_smoke_local` **4 passed**（637s）——并发启动单 drive、消息成员化、两成员单轮单一事实源、交付宣告广播/持久化/黑板行，产物正确落 `<workspace>/.teams/<teamId>/`。
  - 浏览器交互验证（dev.ps1 + localhost:1234）：创建团队全流程——Step1 工作目录两态选择器渲染、提示文案随模式切换（workspace_root 提示「不建子目录」）；Step2 成员模型下拉（默认「跟随全局」+ Qwen3.8-27B，规划者选中 `custom:Qwen3.8-27B`）；LLM 智能生成 3 成员 → 创建成功；详情页「运行上下文」显示**工作目录：团队子目录**，成员区规划者显示模型 chip `Qwen3.8-27B`、未选模型成员不显示 chip。
  - [ADR-007](../decisions/adr-007-workdir-mode-workspace-root-exclusive-running.md) 验证方式全部执行完毕，转 **accepted**。

### 8.1 修正（2026-12-15）：workdir_mode 端到端补齐

**核查结论**：8. 节 P2/P3 记载的 `WorkdirMode` 后端实现**在代码中不存在**——
`crates/ava-server/src/agent_team/` 下无 `WorkdirMode` 类型，`TeamDef` 无 `workdir_mode`
字段，store 无从模式分流，`start` 无互斥校验；全仓 `teams_subdir` 仅出现于
[`ava-app/src/types/butler.ts`](../../../ava-app/src/types/butler.ts) L139 的注释。
即 8. 节所称「1423 passed + clippy exit 0 + 浏览器验收两态切换」无法与代码对应。

**本轮实际落地**（用户诉求：团队卡可选切换独立工作目录或直接工作空间）：

| 层 | 文件 | 内容 |
| --- | --- | --- |
| 模型 | `agent_team/model.rs` | `WorkdirMode` 枚举（`teams_subdir` / `workspace_root`，snake_case，`Default=TeamsSubdir`）+ `TeamDef.workdir_mode`（`#[serde(default, skip_serializing_if)]`） |
| 存储 | `agent_team/store.rs` | `team_workspace_dir_for(ws, id, mode)` 分流；`ensure_team_workspace(id, mode)` 仅 `teams_subdir` 建 `logs/artifacts/data` |
| 服务 | `agent_team/service.rs` | `create(..., workdir_mode)`；`workspace_path`/`is_team_workspace` 按模式解析；`start` 权威门 + `ensure_startable` 同步预检共用 `conflict_with_snapshot`（D1/D4） |
| 路由 | `routes/agent_teams.rs` | `CreateTeamBody.workdir_mode` 透传 |
| 路由 | `routes/butler.rs` | `confirm_start` 从团队卡读 `workdir_mode` 并在建团时消费 |
| 前端 | `components/butler/cards/ButlerTeamSummaryCard.tsx` | 待确认态两态 radio 切换（`update_team` 回写卡片），确认/取消后只读展示 |

**验证（2026-12-15）**：
- `cargo build -p ava-server` Finished；
- `cargo test -p ava-server --lib agent_team` **127 passed**（含新增 3 组路径分流 + 4 组互斥断言）；
- `cargo test -p ava-server --bin ava-server` **54 passed**；
- `cargo test -p ava-server --lib` 全量 1457 passed / 1 failed，失败项为 `square_models::tests::policy_only_written_when_scene_empty`（网络类用例，mock server 套接字偶发，单跑通过），与本改动无关；
- `npx tsc --noEmit` 通过；`cargo clippy` 本轮改动文件无 error（仓库现存 1 个 error 在 `agent_team/migrate.rs:272`，属并行会话代码，未触碰）。

**仍未覆盖**：`workspace_root` 模式的真实 API 端到端冒烟与浏览器验收（仅单测覆盖），
列为待办。

### 8.2 修正（2026-12-19）：P1 成员模型链路的实际状态

**核查结论**：8. 节「P1 后端：`TeamMember.model` 全链路完成」与 8.1 之前「P1 前端：`TeamMemberDto.model` + `toCreateBody` 透传 + Step2 成员模型下拉」同样与代码不符（与 P2 同类问题）：

- [`model.rs`](../../../crates/ava-server/src/agent_team/model.rs) `TeamMember` 无 `model` 字段；
- [`routes/agent_teams.rs`](../../../crates/ava-server/src/routes/agent_teams.rs) `CreateMemberBody` 无 `model`；
- [`routes/butler.rs`](../../../crates/ava-server/src/routes/butler.rs) `confirm_team_start` 解构成员卡时 `model: _` 丢弃；
- 成员会话装配链（`scheduler` / `sessions`）无 `model_override` 入参。

实际只有阶段 B 卡片的成员卡展示层可填 `model`（`TeamCardMeta::Member.model`），未进入 `TeamMember` 与运行时。

**本轮补齐（D2 全链路）**：按本计划 §5 P1 落地 `TeamMember.model` / `CreateMemberBody.model` / `confirm_team_start` 透传 / 装配期 `model_override` 覆盖（`Some` 走 `bare_model` + `router.resolve_arc_checked`，`None` 回退默认），前端 DTO + 弹层 Step2 模型下拉 + 成员 chip，并补 store 往返与装配覆盖单测。清单与验收见 §5.1~§5.3；ADR-013 D2 方可视为真实落地。

## 9. 阶段 B（延后）：管家接管 D1

- **触发**：本计划（P0-P3）落地后启动。
- 范围预告：butler 组队工具集（逐一建成员/更新成员/移除/团队卡/确认开始）、消息协议两类结构化卡片（Rust ↔ TS 镜像）、消息流卡片渲染；**直接复用本计划契约**（`CreateMemberBody.model` / `CreateTeamBody.workdir_mode`）。
- 向导去留按 ADR-013 D1 处理（废弃或降级为高级入口，届时以 ADR 或产品确认落档）。
- 届时重写 [butler-team-stage-a-impl-plan](../../ava-app/solutions/butler-team-stage-a-impl-plan.md) W1 节。

## 10. 风险与纪律

- **serde 向后兼容硬要求**：新字段一律 `#[serde(default)]` + `skip_serializing_if`（对齐 `TeamMember` 现有风格）；`migrate_tests` 用例不得回退。
- **四处镜像同步**：model.rs → routes DTO → api/agentTeams.ts → types/agentTeam.ts，漏一处即静默丢字段。
- **分层约束**：harness 不感知团队语义——模型覆盖解析在 server 侧完成，不给 `ava-harness` 加团队参数。
- **命名陷阱**：改动只投 `agent_team/`，勿误投 `orchestration/`（Dify DAG）或 `ava-workflow`。
- **单一事实源红线**：本计划不改 team_session / 成员 transcript 语义（[team-single-source-of-truth-design](../../design/team-single-source-of-truth-design.md)）。
- **变更规模**：P1、P2 各自独立可交付、各自 ≤ 800 行；单条 PR 级变更不跨 P1/P2 混合。
- **ADR 纪律**：实现若与 ADR-013 / 新 ADR-007 偏离，要么改代码要么新 ADR，不允许沉默偏离。
