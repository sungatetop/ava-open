---
title: 管家组队阶段 B 实施方案：消息流成员卡/团队卡 + 组队工具集 + 确认开始
description: ADR-013 D1 落地方案——管家 agent loop 新增 team_member_card / team_summary_card 两工具经 butler 对话日志下发结构化卡片，用户在卡片上编辑/移除/确认开始，服务端 card-action 端点以卡片为单一事实源一次性 create+start。
keywords: 管家, butler, ADR-013 D1, 组队, 成员卡, 团队卡, conversation.jsonl, card-action
author: AI 助手
date: 2026-12-15
updated: 2026-12-15
status: done
category: solutions
---

# 管家组队阶段 B 实施方案：消息流成员卡/团队卡 + 组队工具集 + 确认开始

## 1. 背景与范围

- 依据：[ADR-013 D1](../decisions/adr-013-team-creation-message-flow-and-contract.md)（管家逐一创建成员 → 成员卡 → 团队汇总卡 → Agent 主动发起确认 → 用户确认后团队才开始运行；W1 弹层向导废弃）；上游设计 [butler-agent-team-design.md](../design/butler-agent-team-design.md) §4/§6；阶段 B 是 [agent-team-model-and-workdir-refactor-plan](../../ava-server/solutions/agent-team-model-and-workdir-refactor-plan.md) §9 的接续。
- 复用已落地契约：`CreateMemberBody.model`（D2）与 `CreateTeamBody.workdir_mode`（D3 + ADR-007 运行互斥）——卡片 UI 直接暴露，确认链路服务端透传。
- 现状事实（2026-12-15 调研）：管家对话不落 harness transcript，独立 `users/<uid>/butler/conversation.jsonl`（[`conversation.rs`](../../../crates/ava-server/src/butler/conversation.rs) `ConversationEntry`，`append_in`/`load_in` 系 API，`APPEND_LOCK` 串行）；「工具 → 写条目 → 广播 `butler_conversation` 全局 WS → 前端按 `kind` 渲染卡」先例完整（`send_message_to_user` 工具、`proposal: Option<ProposalMeta>` 结构化 payload）；`AgentTeamService::create` 一次性整队创建、`start` 幂等；前端 `ButlerMessageItem.tsx` 按 kind 分支渲染。

## 2. 设计决策

### D0 与手动创建入口的关系

本阶段**不替换、不删除**团队页既有手动创建弹层 `CreateAgentTeamModal`（团队页「创建团队」+ 侧边栏「创建智能体团队」两处入口）。管家消息流卡片是新增的第二条路径，二者共用 `AgentTeamService::create` + `start`，服务端约束（角色组合、ADR-007 运行互斥）一致生效。边界裁定见 [ADR-014](../decisions/adr-014-team-manual-creation-entry-retained.md)。

### D1 卡片承载（单一事实源在服务端对话日志）

- `ConversationEntry` 新增 `card: Option<TeamCardMeta>`（仿 `proposal` 先例；serde `default + skip_serializing_if` 向后兼容）；`kind` 新增 `team_member_card` / `team_card`；`content` 保留人类可读摘要（编辑回写同步更新，供搜索/折叠/导出）。
- `TeamCardMeta` 为 serde `tag = "card_type"` 枚举（字段以 [`conversation.rs`](../../../crates/ava-server/src/butler/conversation.rs) 实际结构为准，2026-12-19 核对）：
  - `member`：`name`/`role`/`background?`/`model?`/`removed`——卡片无独立 `card_id` 字段，条目 `entry_id` 即卡片 id，同一 `entry_id` 更新覆盖；
  - `team`：`name`/`topic`/`mode`/`coord_mode?`/`max_turns?`/`workdir_mode?`/`workspace_path?`（2026-12-19 按 [ADR-017](../decisions/adr-017-team-card-workspace-path-and-member-id-unique.md) 补入，发卡时绑定、卡片只读）/`member_entry_ids`（成员卡条目 id 列表）/`status`（`pending|confirmed|cancelled`）/`team_id?`。
- 不复用 `suggestion`（单按钮转委派语义，是事件帧上的字符串，不落盘）。

### D2 组队工具集（butler agent loop 新增两工具）

| 工具 | 输入 | 行为 |
| --- | --- | --- |
| `team_member_card` | `name`、`role`（5 角色）、`background?`、`model?`、`card_id?`（条目 id，提供即更新） | 写/更成员卡条目并广播；结果文本引导 LLM：全部成员就位后调 `team_summary_card` |
| `team_summary_card` | `name`、`topic`、`mode`、`coord_mode?`、`max_turns?`、`workdir_mode?`、`workspace_path?`（缺省 = 当前激活工作区）、`member_entry_ids` | 写团队卡（`status=pending`）并广播；结果文本要求 LLM 等待用户在卡片上确认，不要自行重复询问 |

- 「由 Agent 自觉主动发起确认」靠工具描述 + 结果文本引导（成员就位 → LLM 自主调用汇总卡工具）。

### D3 确认与编辑链路（REST card-action 端点）

`PUT /v1/butler/conversation/card`（`routes/butler.rs`，随 `/v1/butler` nest 受 seat 门禁），body：`entry_id` + `action` + 可选 patch（`name/role/background/model/workdir_mode`，`None`=不变；`model` 空串=清除）：

- `update_member` / `remove_member`（置 `removed=true`）/ `update_team`：更新条目 → 广播。
- `confirm_start`：读团队卡（须 `pending`）→ 按 `member_card_ids` 收集未移除成员卡（缺失 400）→ `ws = workspace_path || active_workspace` → 服务端组装 `TeamMember`（`leader_driven` 时首个 planner 为 leader）→ `agent_teams.create` + `start`（幂等；ADR-007 互斥错误原样上浮）→ 团队卡置 `confirmed`+`team_id` → 追加 assistant 文本条目（成功/失败均落对话流）→ 广播。
- `cancel_team`：置 `cancelled` → 广播。
- 取舍：**不引入草稿团队/逐步成员态**（备选：Rust 增加草稿端点，改动大且跨 crate）；卡片编辑/移除/确认全部回写服务端，前端零组装。

### D4 前端

- `types/butler.ts`：kind 扩展 + `ButlerTeamCardData` 镜像；`wsFrames.ts` 经 `ButlerStreamEntry` 自动携带。
- 卡片组件独立文件（不膨胀 [ButlerConversation.tsx](../../../ava-app/src/components/butler/ButlerConversation.tsx)）：`cards/ButlerTeamMemberCard.tsx`（名称/角色/背景/模型可编辑 + 移除；模型下拉复用模型商店，空=跟随默认）、`cards/ButlerTeamSummaryCard.tsx`（配置概览 + 成员列表（按 `member_card_ids` 从对话流查最新成员卡，已移除标注）+ pending 时「开始执行/取消」、confirmed 时「打开团队」）；[ButlerMessageItem.tsx](../../../ava-app/src/components/butler/ButlerMessageItem.tsx) 挂接两分支。
- 跨窗口跳转：`butlerActions.openTeamDetail`（`emit("butler:open-team", teamId)`）+ App 层监听（对齐既有 `butler:open-session` 模式）。
- 工作目录两态在团队卡展示为只读标签 + `workspace_root` 提示并发约束（编辑暂不支持切换，避免与成员卡引用联动复杂化——见 §5 非目标）。

## 3. 触点清单

| 层 | 文件 | 改动 |
| --- | --- | --- |
| Rust | [conversation.rs](../../../crates/ava-server/src/butler/conversation.rs) + `conversation_tests.rs` | `TeamCardMeta`/`card` 字段/`update_in` |
| Rust | `butler/tools/team_member_card.rs`、`team_summary_card.rs`、[tools/mod.rs](../../../crates/ava-server/src/butler/tools/mod.rs) | 两工具 + 注册（复用 `send_message_to_user` 的写条目+广播模式） |
| Rust | [routes/butler.rs](../../../crates/ava-server/src/routes/butler.rs) + [main.rs](../../../crates/ava-server/src/main.rs) | `put_butler_card_action` + 路由 |
| TS | [types/butler.ts](../../../ava-app/src/types/butler.ts)、[api/butler.ts](../../../ava-app/src/api/butler.ts) | 类型镜像 + `cardAction` |
| TS | `components/butler/cards/*`、[ButlerMessageItem.tsx](../../../ava-app/src/components/butler/ButlerMessageItem.tsx)、[butlerActions.ts](../../../ava-app/src/components/butler/butlerActions.ts)、[butlerStore.ts](../../../ava-app/src/store/butlerStore.ts)、App 层监听 | 卡片渲染/编辑/确认/跳转 |

## 4. 测试与验收

- 单测：card serde 往返（旧 JSON 无 card → None）、`update_in` 替换/缺失；两工具 execute 落条目 + 广播 + card_id 更新覆盖 + 非法 role 拒绝；card-action 端点（update/remove/confirm 主链路：removed 成员排除、create+start 成功后卡状态与 assistant 条目、缺卡 400）。
- 回归：`cargo test -p ava-server --lib`；`tsc --noEmit`。
- 真实冒烟（local 供应商）：对话式组队全流程——意图 → 两成员卡逐一就位（其一指定 Qwen3.8-27B）→ 团队卡 → 编辑/移除 → 确认开始 → 团队运行 → 打开团队。
- 浏览器验证：卡片渲染/编辑/移除/确认/跳转。

> **ADR-013 验证方式回链**：ADR-013「验证方式」要求的三项证据均可由本节与 §6.4 兑现——①卡片以 `ConversationEntry.card` 结构化落盘并经单一 WS 广播（§6.1 决策 1-4，单测覆盖 serde 往返与 `update_in`）；②确认建团仅由用户在团队卡上点击触发，LLM 无法自行建团（§6.1 决策 7-8 + prompt 纪律段）；③编辑/移除/确认全链路在真实 API 冒烟中跑通（§6.4）。若后续变更破坏其中任一项，须新写 ADR 显式推翻而非静默偏离。

## 5. 非目标（本期不做）

- `ButlerConversation.tsx`（1,342 行）拆分（设计文档 P1-2，独立工作项；卡片组件落独立文件已规避膨胀）。
- 团队卡上编辑 `workspace_path`（ADR-011 关联工作区契约，发卡时绑定、卡片只读；见 [ADR-017](../decisions/adr-017-team-card-workspace-path-and-member-id-unique.md)）；`workdir_mode` 切换已支持（待确认态两态 radio，见 [改造计划](../../ava-server/solutions/agent-team-model-and-workdir-refactor-plan.md) §8.1）。
- 团队运行事件进对话流（维持「运行摘要进信箱」分工）；编排节点引用团队（设计 §6-③）；团队页既有手动创建弹层 `CreateAgentTeamModal` 长期保留（[ADR-014](../decisions/adr-014-team-manual-creation-entry-retained.md)），不因管家组队上线删除；阶段 A 规划的 `ButlerTeamWizard.tsx` 已废弃（ADR-013 D1）。

## 6. 实施记录（2026-12-15 验收通过）

### 6.1 B1 Rust 落地决策

1. `ConversationEntry` 增 `card: Option<TeamCardMeta>`（serde `default + skip_serializing_if`，旧 jsonl 无 card → None 向后兼容）；`kind` 新增 `team_member_card` / `team_card`；`content` 保留人类可读摘要并随编辑回写。
2. `TeamCardMeta` 为 `tag = "card_type"` 枚举（`Member` / `Team`），成员卡同 `entry_id` 更新覆盖、团队卡状态机 `pending → confirmed | cancelled`。
3. `update_in` 原位替换单条目（`APPEND_LOCK` 串行保护），不追加新行。
4. `team_member_card` / `team_summary_card` 工具复用 `send_message_to_user` 的「写条目 + `broadcast_entry` 广播」模式；成员卡工具支持 `card_id` 提供即更新。
5. card-action 单端点多 action（`PUT /v1/butler/conversation/card`）：`update_member` / `remove_member` / `update_team` / `confirm_start` / `cancel_team`。
6. `confirm_start` 工作目录解析 `workspace_path || active_workspace`；`leader_driven` 时首个 planner 角色成员为 leader。
7. 确认建团成功与失败**均追加 assistant 文本条目**进对话流（失败时卡片保持 pending 可重试）。
8. `agent_teams.create + start` 一次完成，ADR-007 运行互斥错误原样上浮。
9. [prompt.rs](../../../crates/ava-server/src/butler/prompt.rs) 新增「组队纪律」段：强制用卡片工具、发出团队卡后停下等确认。

### 6.2 B2 前端落地决策

10. [types/butler.ts](../../../ava-app/src/types/butler.ts) kind 联合扩展 + `ButlerTeamMemberCardData` / `ButlerTeamCardData` 类型镜像；WS 帧经既有 `ButlerStreamEntry` 透传，无投影丢字段。
11. 卡片组件独立文件 `components/butler/cards/`（成员卡可编辑名称/角色/背景/模型 + 移除；团队卡概览 + 成员列表按 `member_card_ids` 从对话流实时解析成员卡——故成员卡改名/改角色自动同步到团队卡列表，无需数据级同步）。
12. 跨窗口跳转 `butler:open-team` 事件 + App 层监听（对齐 `butler:open-session` 先例）。

### 6.3 冒烟阶段追加决策（两轮修复 + 一轮补强）

13. **card_type 判别值契约修正**：组件初版误用条目级 kind 值（`"team_member_card"` / `"team_card"`）判别 `card.card_type`，导致卡片永远落到纯文本兜底分支。Rust serde `tag = "card_type"` + `rename_all = "snake_case"` 的实际 tag 值是 **`"member"` / `"team"`**（条目级 kind 与卡片 tag 是两个维度）。TS 镜像已对齐，卡片渲染恢复正常（成员卡控件、团队卡按钮均实证）。
14. **max_turns 归一（正整数、无「无限」语义）**：`agent_team::service::create` 校验 `max_turns >= 1`（拒 0），前端建团表单缺省 10。初版 confirm_start `unwrap_or(0)` + 「0=不限」注释系对平台语义的误读，建团必败。收敛为：[conversation.rs](../../../crates/ava-server/src/butler/conversation.rs) 新增 `DEFAULT_TEAM_MAX_TURNS = 10`；`team_summary_card` 工具解析时把缺省/0 归一为 10；[routes/butler.rs](../../../crates/ava-server/src/routes/butler.rs) `effective_team_max_turns` 兜底（None/0 → 10）；团队卡 UI 缺省显示「至多 10 轮（缺省）」。
15. **发卡时角色组合校验**：冒烟中管家发出 planner+worker+worker 的协作团队卡，确认时被 `agent_team::service::create` 以「至少需要 1 名参与者」（worker 不计入 participant，`TeamMode::role_requirements`）拒绝——错误要等用户确认才暴露。补两处：① `team_summary_card` 工具在发卡时按同规则校验组合并报错（管家当场可修正，不再让无效卡流到用户）；② 组队纪律段补充各形态角色组合要求（头脑风暴 ≥2 参与者；辩论 ≥1 主持者 + ≥2 参与者；苏格拉底 ≥1 主持者 + ≥1 参与者；会议 ≥1 规划者 + ≥1 主持者 + ≥1 参与者；协作 ≥1 规划者 + ≥1 参与者）。对既有 pending 旧卡，经成员卡编辑（worker → participant）修正组合后确认成功，同时实证了编辑链路。

### 6.4 冒烟结果（真实 API，local 供应商 Qwen3.8-27B）

- **静态验证**：`cargo test -p ava-server --lib` 1442 passed、`--bin ava-server` 54 passed、`cargo clippy -p ava-server` 0 error（仅并行会话引入的既有 unused-deps 警告）、`tsc --noEmit` 通过。
- **浏览器验证（b3card1215 会话）**：成员卡渲染（名称/角色徽章/背景/模型行 + 编辑/移除）✓；成员卡改名原位更新且团队卡成员列表同步 ✓；成员卡编辑态（名称/角色 5 值/背景/模型/取消/保存）✓；团队卡渲染（待确认徽章、主题/形态/轮数/工作目录、成员列表、取消/开始执行）✓；成员卡角色编辑 worker→participant ✓；确认建团 ✓（徽章变「已确认」、`team_id` 回填落盘 `team-18f1348c35827864`、「打开团队」按钮出现、「1 运行中」）；打开团队跳转 agent_team 详情视图 ✓（运行中、3 成员角色正确、轮次 0/10——归一后 max_turns 生效）。
- **console 定性**：仅 2 条既有数据 404（管家工作台残留产物 `login-fix-team-cards.md` 已被管家删除，点击预览 404），早于阶段 B 的历史遗留测试数据，非本次缺陷。
- **失败重试体验实证**：max_turns=0 与组合不合法两次失败均以 assistant 文本条目落对话流、卡片保持 pending、修正后原地重试成功。
