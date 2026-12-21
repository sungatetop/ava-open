---
title: 管家接管智能体团队的 Agent Team 设计方案
description: 让管家（Butler）成为智能体团队与项目级团队任务的唯一管理入口：下发项目 → 管家组队 → 编排/协作双形态执行 → 群聊跨实例运行面，给出四模块（管家/团队/编排/群聊）的现状断点、目标架构、接线方案与分阶段落地。
keywords: 管家, Butler, 智能体团队, Agent Team, orchestration, 编排, loop engineering, 同事群聊, 跨实例, 项目任务
author: AI 助手
date: 2026-12-14
updated: 2026-12-17
status: draft
category: design
---

# 管家接管智能体团队的 Agent Team 设计方案

> 事实依据：本文第 2 节全部来自 2026-12-14 源码调研（前端 `ava-app/src`、后端 `ava/crates/ava-server`）；竞品对照见 [TRAE Agent Team 资料汇编](../references/trae-agent-team-reference.md)。功能现状参考 [智能体团队指南](../references/agent-team-guide.md)、[群聊指南](../references/group-chat-guide.md)、[编排指南](../references/orchestration-guide.md)。

## 1. 背景与产品方向

产品方向（已确认）：

1. **管家对应 Super Agent**：管家是人格化总控对话面，用户不需要记住"该找哪个模块"。
2. **智能体团队是团队形态本体**："多智能体仿真"只是早期叙事，应去掉仿真语义；五种运行模式（brainstorm / debate / socratic / meeting / collaboration）是团队的真实协作形态。
3. **团队管理接入管家，由管家接管**：用户把项目下发给管家，管家负责创建智能体团队、协助项目任务的执行。
4. **orchestration 编排本质是 loop engineering**：对标腾讯 Loop Forge，节点类型更多；它是团队执行任务的流程载体，不是独立品类。
5. **同事群聊是智能体团队的另一种形态**：跨实例（多个 Ava 实例的智能体在同一群里协作），与本地团队共享同一套团队/角色抽象，是团队的另一张运行面。（**2026-12-14 确认：跨实例装配暂不考虑**，移出本轮范围，见 §6）

对标 TRAE 的四个构件（团队助理 / Agent Team / Agent Flow / 飞书 bot），ava 全部有对应物，**差距不在构件而在装配**——四个模块目前互不打通。

## 2. 现状事实与断点

### 2.1 四模块现状

| 模块 | 运行机制 | 关键事实 |
| --- | --- | --- |
| 管家 butler | 会话只发现不创建（`session_type="butler"` 专属端点）；运行事件走 per-session WS `/ws/session/{id}`；全局事件走 `/ws/events`（`butler_conversation` / `butler_notice` / `roster`） | 前端动作**全部是按钮回调**（[butlerActions.ts](../../../ava-app/src/components/butler/butlerActions.ts)：`delegateToButler` 把建议作为文本回发对话、`focusWorkerSession` 跨窗口跳转、`openModelSettings`），**无 LLM 工具 schema**；"派发 worker"能力全在后端 agent loop |
| 智能体团队 agent-team | **完全后端驱动**：[agent_team/scheduler.rs](../../../crates/ava-server/src/agent_team/scheduler.rs) 黑板模型，成员为对等主智能体，按就绪集调度，并行/串行自然涌现；WS `/ws/agent-teams/{teamId}` | 创建/启动/停止/干预/智能生成成员/任务板/共识端点齐全（[agentTeams.ts](../../../ava-app/src/api/agentTeams.ts)）；五模式角色校验权威在 [model.rs:33-61](../../../crates/ava-server/src/agent_team/model.rs)；任务板/共识由成员工具写 `<team>/.teams/` 下 tasks.json / consensus.json |
| 编排 orchestration | 执行后端在 **ava-server**（[orchestration/executor.rs](../../../crates/ava-server/src/orchestration/executor.rs)）；Agent/LLM 回合经 `OrchestrationTurnHost` trait 复用会话层（harness 运行时） | 40 种节点类型；`human_input` 节点已是 HITL 一等公民（`awaiting_input` 状态 + 前端表单续跑）；编排 Agent 节点 `agent_id` **只能引用智能体广场**，不能引用团队/成员 |
| 同事群聊 group | 成员 = 智能体广场注册的**远端 Ava 实例**（peer_id）；跨实例经 ava-server 群镜像代理中转 ava_square，非直连；智能体回复由各实例自己的 ava-server 按 policy 唤起 | REST 镜像分页 + 全局 WS 推送 + 60s 兜底轮询；交付物结构与团队端**同构**（后端注释确认）但前端 types 互不 import |

### 2.2 三条断点（装配差距）

1. **管家感知不到团队**：butler 目录/store/api 对 agent-team / orchestration / group **零 import**（唯一命中是 Tailwind class）。管家的 roster 只感知 worker 会话，不能创建团队、不能接收团队事件。
2. **团队与编排互相隔离**：两目录零互相 import，类型契约各自独立；团队调度器显式排除子 Agent 编排工具；编排图不能引用团队。流程化项目任务没有"团队"可选，讨论协作型任务没有"流程"可走。
3. **人工确认两套体系**：编排的 `human_input` 节点与主会话审批事件（`ApprovalRequest`/`ApprovalReply`）未打通；管家对话面也看不到任何一方的确认请求。

## 3. 目标形态

### 3.1 总体架构

```
                    ┌────────────────────────────────────────┐
                    │            管家（Super Agent）           │
                    │  唯一管理入口 + 唯一对话面 + 唯一确认面     │
                    └───┬───────────────┬───────────────┬─────┘
              组队/派活  │        事件汇聚 │        确认转发 │
                        ▼               ▼               ▼
        ┌──────────────────────┐ ┌──────────────┐ ┌──────────────────┐
        │ 智能体团队（本体）      │ │ 编排（执行载体）│ │ 同事群聊（跨实例面）│
        │ 本地多智能体协作       │ │ loop engineer │ │ 远端实例团队运行面 │
        │ scheduler 黑板模型    │ │ 40 节点+HITL  │ │ 广场 A2A 中转     │
        └──────────┬───────────┘ └──────┬───────┘ └────────┬─────────┘
                   │      两种执行形态互为补充，共享角色/任务/产物抽象       │
                   └──────────────┬────┴──────────────────┘
                                  ▼
                    项目上下文（工作区/仓库）+ 产物空间（画布/.teams）
```

> 注：图中同事群聊框本轮**不接线**（跨实例装配暂缓，备忘见 §5.4）；本轮装配范围 = 管家 ↔ 团队 ↔ 编排。

三个"唯一"是本方案的核心约束：**入口唯一**（组队、派活、查状态都从管家对话发起）、**对话面唯一**（团队运行状态以摘要回流管家，用户不在四个模块间跳转找信息）、**确认面唯一**（一切人工确认都表现为管家对话里的审批卡）。

### 3.2 项目任务闭环

1. **下发**：用户在管家对话描述项目（可附工作区/仓库路径）。
2. **组队**：管家读项目上下文，产出"组队建议卡"（团队名、模式、成员及角色），用户确认后创建团队。上下文来源对齐 TRAE 的"仓库即团队上下文"：复用既有 `POST /v1/agent-teams/generate-agents`（按主题与模式生成成员），项目级场景增加工作区路径作为生成输入。
3. **拆解**：管家把项目拆成任务清单，经团队任务板工具写入 `<team>/.teams/tasks.json`，任务可标注执行形态。
4. **执行**（双形态，按任务性质选择）：
   - **协作形态**：团队自驱动（scheduler 黑板模式）——适合发散讨论、方案评审、并行研究；
   - **流程形态**：编排图驱动——适合有明确阶段、分支、重试与人工卡点的流程化任务；编排节点引用团队/成员执行。
5. **确认**：编排 `human_input` 节点或团队审核请求，统一转为管家对话中的审批卡，用户在管家面批准/驳回后回填续跑。
6. **回流**：团队/编排运行事件以轻量摘要进管家信箱（不灌满对话流），产物落画布与 `.teams` 产物目录。最小闭环已按 [ADR-010](../ava-server/decisions/adr-010-team-feed-letter-and-read-team-messages.md) 落地：团队启停/成员回合终态/交付宣告经 `butler::letter::deliver` 回流管家（运行中以 steering 步间插话），管家可调 `read_team_messages` 按需拉取团队消息流。
7. **跨实例**（暂缓）：团队中标注为"远端"的成员经广场 A2A 在同事群聊运行面协作——已确认本轮不实施，方案备忘见 §5.4。

## 4. 设计决策

- **D1 管家是团队唯一管理入口；团队页面保留为管理/运行面，不新增一级导航。** 管家接管的是"创建、派活、看状态、做确认"，团队详情页继续承担成员消息流、任务板、共识、控制台等重运行界面。管家卡片/摘要跳转复用 `focusWorkerSession` 同款跨窗口机制进入团队详情。反证可被推翻的情形：若后续实测用户从团队页发起管理的频率高于管家，则降级为双入口。
- **D2 管家动作能力分两阶段升级，先"引导入口"后"工具化"。** 阶段 A（前端）：`butlerActions` 新增团队动作——管家窗口提供组队/派活的引导入口（内嵌向导 + 确认后前端调既有 API：`generate-agents`、`POST /v1/agent-teams`、`start`、`intervene`），人工确认天然内建，不新增任何路由；对话流留痕采用文本回发（对齐 `delegateToButler` 先例）。注意：对话流中由 LLM 主动产出的"建议卡"依赖后端事件携带结构化字段（`ButlerStreamEntry.suggestion` 即此模式），冻结期内不做——引导式入口是纯前端唯一形态，卡片形态随阶段 B 工具调用的渲染一起成立。阶段 B（后端）：将 `team_create` / `team_task_write` / `team_flow_run` 注册为管家 agent loop 的工具（Rust 侧），LLM 可直接完成组队与派活，渲染为对话流卡片。理由：阶段 A 冻结期合规且立刻可用；阶段 B 是引擎契约变更，须先有 ADR。实施细节见 [阶段 A 实施方案](../solutions/butler-team-stage-a-impl-plan.md)。**该 D2 的阶段 A/B 之分已被 [ADR-013 D1](../decisions/adr-013-team-creation-message-flow-and-contract.md) 取代**：组队不再经前端向导，而是管家在对话流发成员卡/团队卡（工具化能力一步到位），阶段 B ① 已按此落地。
- **D3 团队契约从"一次性会话"升级为"项目任务载体"。** `TeamDefDto` 增加项目上下文字段（工作区路径引用、项目描述），产物空间沿用 `<team>/.teams/` 目录并向画布暴露；任务板条目增加"执行形态"标注（协作 / 编排图引用）。该字段扩展是跨 crate 契约变更（前端 types 镜像 + Rust DTO + DB），须 ADR 后实施。
- **D4 编排是流程形态的执行载体：编排节点引用域扩展。** `AgentNodeConfig` 的引用域从"仅广场 agent_id"扩展为两类——广场智能体、团队成员（`team_id + member_id`）；执行时该节点等价于"向该成员派发节点输入并等待其回合完成"，复用既有 `OrchestrationTurnHost`。不新增节点类型（40 种已够多），扩展既有 Agent 节点引用域是最小改动。团队侧不反向依赖编排：scheduler 保持黑板模型不变，编排图只是"另一种调度者"。图模型契约变更，须 ADR。
- **D5 人工确认统一走管家对话面。** 编排 `human_input` 请求与团队审核请求统一转为管家对话流中的审批卡（复用现有审批卡渲染），提交后回填对应端点（编排 `POST .../human-input`、团队 `review`）。实现上以"确认请求路由表"（requestId → 回填端点）解耦来源，不把编排/团队事件硬塞进主会话审批通道。
- **D6 同事群聊与团队的抽象共享及跨实例运行面：暂缓。** 方向（群聊=团队跨实例形态、共享 `TeamMemberSpec` / `DeliverableRef` 抽象、远端成员经广场 A2A 执行）已确认，但**本轮不落地**：不抽取共享类型、不引入远端成员，`types/agentTeam.ts` 与 `types/group.ts` 维持各自独立。重启条件：跨实例协作进入产品主线，或两套类型重复开始产生维护成本。届时按 §5.4 备忘执行，并先立 ADR（该方向的 ADR 尚未产出）。

## 5. 模块接线方案

### 5.1 管家侧（阶段 A 全部前端）

| 改动 | 位置 | 内容 |
| --- | --- | --- |
| 组队向导 | ~~[butlerActions.ts](../../../ava-app/src/components/butler/butlerActions.ts) + 新增 `ButlerTeamWizard.tsx`~~ | **已废弃（ADR-013 D1）**：管家侧不再新增弹层向导，改为消息流成员卡/团队卡（阶段 B 已实现，见 [阶段 B 实施方案](../solutions/butler-team-stage-b-impl-plan.md)）。**注意**：团队页既有手动创建弹层 `CreateAgentTeamModal` 与侧边栏入口**长期保留**，双入口并存（[ADR-014](../decisions/adr-014-team-manual-creation-entry-retained.md)） |
| 派活入口 | [ButlerDispatchSheet.tsx](../../../ava-app/src/components/butler/ButlerDispatchSheet.tsx) | **已实施**（见 §6 阶段 A 现状）：快捷入口 → 选团队 + 任务描述 → `intervene`（停止态任务消息自动启动）→ 跳详情 + 留痕 |
| 团队事件摘要 | [store/butlerTeamBridge.ts](../../../ava-app/src/store/butlerTeamBridge.ts)（不改 butlerStore） | **已实施**（见 §6 阶段 A 现状）：团队事件走专用 WS（不在全局流内）：bridge 管理运行态团队的 per-team 连接 + 60s 清单轮询；`TeamStatus` / `team_deliverables` / `team_system_notice` → 信箱摘要（bridge 自持 summaries，ButlerWindow 信箱渲染处合并），条目附跳转团队详情 |
| 确认面 | 管家审批卡渲染处（阶段 B-④） | **未实施**：确认请求路由表：编排 `human_input` / 团队审核 → 同一审批卡 → 各自回填端点 |

### 5.2 团队侧（阶段 A 前端零改动；阶段 B 契约扩展）

- 阶段 A 不改团队任何代码：管家动作全部落在既有端点上。
- 阶段 B：`TeamDefDto` 加项目上下文字段（D3）；成员工具集不扩（scheduler 显式排除编排工具的既有设计保持）。
- 冻结期注意：`teamEventReducer` 若因新事件扩展，必须同步补投影测试（P0-2 已建立回归基线）。

### 5.3 编排侧（阶段 B，须 ADR）

- `AgentNodeConfig` 引用域扩展（D4）：属性面板增加"引用团队成员"选择器（选团队 → 按成员过滤）；执行器在解析节点时区分广场引用与团队引用，团队引用经成员绑定的 agent 执行。
- `human_input` 事件接管家确认面（D5）：`OrchestrationEvent::HumanInputRequested` 同时投递管家信箱 + 生成审批卡。

### 5.4 群聊侧（暂缓，本轮不实施）

> 2026-12-14 确认：跨实例装配暂不考虑，以下保留为重启时的方案备忘。

- 抽取 `types/shared/teamMember.ts`（`TeamMemberSpec`）与 `DeliverableRef`，`types/agentTeam.ts` 与 `types/group.ts` 改为消费共享类型（字段保持兼容迁移）。
- 团队成员声明远端属性；远端成员的执行通道 = 群聊消息 + policy 唤起（复用 ava_square A2A 链路，不在本地 scheduler 内模拟远端）。

## 6. 分阶段落地

| 阶段 | 内容 | 冻结期合规 |
| --- | --- | --- |
| **A 管家接管（冻结期内）** | 组队向导 / 派活入口 / 团队事件信箱摘要 + 管家团队查询工具（实施细节见 [阶段 A 实施方案](../solutions/butler-team-stage-a-impl-plan.md)）→ **现状（2026-12-16）**：管家侧新向导（`ButlerTeamWizard`）已被 ADR-013 D1 废弃、改由消息流卡片承组队；团队页手动弹层入口保留（[ADR-014](../decisions/adr-014-team-manual-creation-entry-retained.md)）；**W3 团队事件桥已实施**（`store/butlerTeamBridge.ts` + 信箱合并渲染，14 例单测）；**管家「看得见」已补 Rust 只读工具 `list_teams`**（团队盘点 + 单团队详情/任务看板，`ButlerDeps.agent_teams` 装配 + prompt 团队感知纪律，5 例单测）——这是阶段 A 唯一一处 Rust 改动，仅读不写；**W2 派活入口已实施**（`dispatchToTeam` 经 intervene 投递、停止态自动启动 → 跳团队详情 → 管家会话留痕；`ButlerDispatchSheet.tsx` 面板 + 信箱顶部入口） | ✅ 合规（不改 routes、不新增 `.route(`、投影改动带测试；Rust 改动限定只读查询工具） |
| **B 流程载体与工具化（冻结期外）** | ① 管家动作工具化（butler agent loop 注册团队工具）；② `TeamDefDto` 项目字段扩展；③ 编排节点引用团队；④ 确认面统一 → **现状（2026-12-15）**：① 已完成并通过验收（[阶段 B 实施方案](../solutions/butler-team-stage-b-impl-plan.md)），②③④ 未开工（契约变更须先立 ADR，见 §7） | ❌ 涉及 Rust 模块扩展与跨 crate 契约，须先落 ADR；建议按 ②→③→④ 排序，每步独立可回滚 |
| **C 跨实例运行面（暂缓）** | 已确认暂不考虑：共享成员/产物抽象、远端成员入群聊、组队声明成员分布均移出本轮范围，备忘见 §5.4 | — 暂缓；重启前须先立 ADR |

阶段 A 依赖 P1-2 对 `ButlerConversation.tsx` 的先行拆分——**该拆分已完成**（1,342 → 534 行，卡片渲染组件独立到 `components/butler/cards/`），此后不再阻塞阶段 B 的 ④。阶段 B 的 ②③ 均触达 ava-server 与跨 crate 契约，与成熟化计划 Rust 侧解冻节奏对齐。

## 7. ADR 触发点

> **编号勘误（2026-12-15）**：本节原以 ADR-010~013 作为占位编号，但该区间已被 app-host 插件契约（ADR-010/011）、无导师机制（ADR-012）与组队消息流（ADR-013）实际占用。以下表格按**实际状态**重写，ADR 编号在产出时按 `ava/docs/ava-app/decisions/` 目录内连续分配（2026-12-19 核查：014~016 已分别用于手动入口保留、CSS 单一来源动效 token、缓存命中率展示，017 用于团队卡工作空间绑定与成员 id 去重（[ADR-017](../decisions/adr-017-team-card-workspace-path-and-member-id-unique.md)），下一个可用编号为 ADR-018）。

| 决策 | 实际状态 | 触发时机 |
| --- | --- | --- |
| 管家动作工具化（butler agent loop 工具集扩展；建议卡 → 工具调用的通道切换） | **已落地**，由 [ADR-013 D1](../decisions/adr-013-team-creation-message-flow-and-contract.md) 裁定 + [阶段 B 实施方案](../solutions/butler-team-stage-b-impl-plan.md) 实现（`team_member_card` / `team_summary_card` 两工具 + card-action 端点） | 已完成（2026-12-15 验收） |
| 团队创建双入口边界（手动弹层 + 管家卡片） | **已落地**：[ADR-014](../decisions/adr-014-team-manual-creation-entry-retained.md)（手动入口长期保留） | 已完成（2026-12-15） |
| 团队契约升级为项目任务载体（`TeamDefDto` 字段扩展 + 产物空间约定） | 未产出，待新 ADR | 阶段 B-② 开工前 |
| 编排 Agent 节点引用域扩展（广场智能体 + 团队成员） | 未产出，待新 ADR | 阶段 B-③ 开工前 |
| 团队/群聊共享成员与产物抽象（types 层模块边界调整） | 未产出，暂缓 | 跨实例重启时再产出 |

补充事实：工作空间两态与 `workspace_root` 运行互斥已由 [ADR-007（ava-server）](../../ava-server/decisions/adr-007-workdir-mode-workspace-root-exclusive-running.md) 裁定（accepted），并被 ADR-013 D3 引用，不需另立。

阶段 A（建议卡）不触发 ADR：不改变任何对外契约与模块边界，属既有能力装配。

## 8. 风险与开放问题

- **管家对话流被运行事件灌满**：团队/编排事件只进信箱（轻量摘要 + 跳转），不进对话流；若实测信箱噪音过高，按团队粒度聚合。
- **双执行形态的认知负担**：管家拆解任务时自动标注形态并解释选择理由；用户仍可在团队页改走另一形态，以实测决定是否收敛为单形态。
- **编排引用团队的执行语义**：团队成员回合与广场智能体回合的宿主契约需在先立 ADR（阶段 B-③）中明确（成员的 planner/moderator 角色语义在流程形态下如何降维——建议流程形态下一律按 worker 执行，角色语义只在协作形态生效）。
- **远端成员的权限边界（暂缓）**：群聊 policy（答疑不作业）与团队派活的冲突须在该方向重启时的 ADR 中给出能力声明约束（远端成员仅接收其 `skills` 声明覆盖的任务）。
- **契约无团队级工具箱字段**：使用指南描述的"团队工具箱四档"在当前 DTO 中未暴露，阶段 B-② 契约扩展时一并核实补齐，避免文档与代码漂移。
