---
title: ADR-017：团队卡发卡时绑定工作空间（卡片只读）且成员 id 按名称清洗去重
description: 管家团队卡新增 workspace_path 字段，由发卡工具在创建时绑定当前激活工作区、卡片上只读展示（update_team 不可改），确认开始时用卡片值回退激活工作区同时作为 create 与 start 的工作区；成员 id 由名称清洗归一并以 -2/-3 后缀去重，空名称拒绝。
keywords: ADR, 管家组队, 团队卡, workspace_path, member_id, 去重, confirm_start
author: AI 助手
date: 2026-12-19
status: accepted
category: decisions
---

# ADR-017：团队卡发卡时绑定工作空间（卡片只读）且成员 id 按名称清洗去重

## 状态

已采纳（accepted）。生效范围：管家组队阶段 B 卡片契约与确认建团链路。落地载体：[conversation.rs](../../../crates/ava-server/src/butler/conversation.rs)（`TeamCardMeta::Team.workspace_path`）、[team_summary_card.rs](../../../crates/ava-server/src/butler/tools/team_summary_card.rs)（发卡参数）、[routes/butler.rs](../../../crates/ava-server/src/routes/butler.rs)（`confirm_team_start` / `card_team_action`）、[routes/agent_teams.rs](../../../crates/ava-server/src/routes/agent_teams.rs)（`create_agent_team`）、[agent_team/model.rs](../../../crates/ava-server/src/agent_team/model.rs)（成员 id 生成）、[ButlerTeamSummaryCard.tsx](../../../ava-app/src/components/butler/cards/ButlerTeamSummaryCard.tsx)（只读展示）。

## 背景

- 现状（2026-12-19 代码核查）：[`TeamCardMeta::Team`](../../../crates/ava-server/src/butler/conversation.rs) 无 `workspace_path` 字段；[`confirm_team_start`](../../../crates/ava-server/src/routes/butler.rs) 仅取 `state.active_workspace()` 回退 `state.workspace_root` 作为建团工作区（L598-604）。管家对话期间用户若切换激活工作区，确认时团队会落到与发卡时不同的工作区，卡片上看不到也无法固定。
- [`confirm_team_start`](../../../crates/ava-server/src/routes/butler.rs) 与 [`create_agent_team`](../../../crates/ava-server/src/routes/agent_teams.rs) 均以 `format!("member-{name}")` 直接拼接成员 id，无字符清洗、无碰撞去重、不拒绝空名称：同名成员（管家常见追问补充）会产生重复 `member_id`，黑板/消息流按 `member_id` 标识成员，重复 id 即串台；名称含空格/斜杠等会生成难以在 UI/日志中辨识的 id。
- [`routes/butler.rs`](../../../crates/ava-server/src/routes/butler.rs) `card_team_action` 已允许 `update_team` 改写 name/topic/mode/coord_mode/max_turns/workdir_mode；[阶段 B 实施方案](../solutions/butler-team-stage-b-impl-plan.md) §5 明确不改 `workspace_path`（ADR-011 关联工作区契约）。
- 约束：[ADR-007（ava-server）](../../ava-server/decisions/adr-007-workdir-mode-workspace-root-exclusive-running.md) 要求 `workspace_root` 团队同工作区运行互斥，其校验以 `TeamDef.workspace_path` 为准；[ADR-013](adr-013-team-creation-message-flow-and-contract.md) D3 要求卡片链路与表单链路契约一致；已有 `team.json` 旧数据（无字段）须可按 serde default 兼容。

## 决策

### D1 团队卡发卡时绑定工作空间

- `TeamCardMeta::Team` 新增 `#[serde(default, skip_serializing_if = "Option::is_none")] workspace_path: Option<String>`；`team_summary_card` 工具新增可选参数 `workspace_path`，发卡时调用方（管家工具装配）注入当前激活工作区（路径经 `strip_verbatim_prefix` 落普通形态）；未提供时由确认链路回退当前激活工作区。
- 卡片上的 `workspace_path` **只读**：`card_team_action` 的 `update_team` 不修改该字段；前端团队卡仅展示（折行/路径样式），不提供编辑控件。
- `confirm_team_start` 用卡片 `workspace_path`（trim 非空）作为建团与 `start` 的**同一个**工作区路径，缺省回退 `active_workspace`（旧卡无字段与现状一致）。
- 错误路径保持现状：`create` 失败追加 assistant 提示且卡片保持 `pending` 可重试；`workspace_root` 运行互斥错误原样上浮（ADR-007）。

### D2 成员 id 按名称清洗去重

- 新增统一生成函数（`agent_team::model`）：输入 `name`，先 trim，后按白名单清洗（保留字母、数字、CJK、`_`、`-`，其余字符折叠为 `-` 并去除首尾 `-`）；清洗后为空 → 返回错误（空名称/纯符号名称拒绝建团，不做自动编号）。
- 基础 id 为 `member-<清洗后名称>`；与同队列已有 id 碰撞时依次追加 `-2`、`-3`… 取首个未占用值（按顺序在成员列表上一次性生成，保证稳定可复现）。
- 同一规则同时用于 `create_agent_team`（REST 手动入口）与 `confirm_team_start`（卡片确认），卡片成员卡的 `entry_id` 仍为卡片自身 id，不作为 `member_id`；成员名称字段原样保留（不做清洗改写）。

## 备选方案与否决理由

1. **确认时始终使用当前激活工作区（现状）**：否决——管家组队发生在对话流，用户随时可能切换工作区；发卡与确认之间切换会导致团队落错项目，且卡片上没有可核对的工作区信息。卡片绑定后所见即所得。
2. **卡片可编辑 `workspace_path`（随 update_team 改）**：否决——与阶段 B §5 非目标及 ADR-011 关联工作区契约冲突；工作区属于团队运行上下文而非成员配置，可在团队详情/表单侧调整，卡片只承担「确认」语义，减少中途切换工作区带来的成员工具集/白名单不一致风险。
3. **成员 id 用 uuid / 递增序号（`member-1`、`member-2`）**：否决——`member_id` 在黑板、消息流与日志中作为人类可读标识出现（`member-<n>` 或 `agent-<agentId>`，见 model.rs 文档），uuid 不可读；纯序号丢失名称语义且跨重启不稳定。清洗+后缀兼顾可读与唯一。
4. **碰撞时拒绝建团要求改名**：否决——管家逐一发卡时用户可能保留同名成员（不同职责），拒绝会让用户被迫往返改卡；后缀去重对用户无感且结果可预期。

## 后果

- 正面：卡片所见工作区与确认后团队落盘工作区一致，消除对话期间切换工作区导致的落错项目风险；成员 id 唯一可读，黑板/消息流不再串台；空名称在入口即被拒绝，错误可读。
- 负面：`team_summary_card` 参数与 `TeamCardMeta::Team` 增加字段，Rust ↔ TS 镜像（`types/butler.ts`）须同步；旧卡（无 `workspace_path`）行为回退激活工作区，与现状一致；清洗规则对特殊字符存在不可逆归一（如 `A/B` 与 `A B` 清洗后同为基础名，靠后缀区分）。
- 待办（追踪）：[阶段 B 实施方案](../solutions/butler-team-stage-b-impl-plan.md) 团队卡字段与工具输入表已同步；`workspace_root` 模式下管家确认自动启动路径的互斥校验仅单测覆盖，真实 API 冒烟列为待办（见 [改造计划](../../ava-server/solutions/agent-team-model-and-workdir-refactor-plan.md) §8.1）。
- 触发条件：若用户需要在卡片上切换工作区，或成员去重后缀导致外部引用（任务/黑板外部引用）歧义，重新审视本决策并新写 ADR。

## 验证方式

- 单测：`TeamCardMeta::Team` serde 往返含/不含 `workspace_path`（旧 JSON → None）；`team_summary_card` 工具带 `workspace_path` 发卡落条目与广播；`confirm_team_start` 使用卡片 `workspace_path`（与激活工作区不同时创建并落到卡片值）、卡片无值回退激活工作区；`update_team` 不改 `workspace_path`；成员 id 清洗去重单测（同名 `-2`/`-3`、特殊字符折叠、空名称拒绝）；`workspace_root` 互斥校验覆盖管家确认自动启动路径（第二个同工作区 `workspace_root` 团队确认被拒且错误上浮、卡片保持 pending）。
- 回归：`cargo test -p ava-server --lib`；前端 `npx tsc --noEmit`、`npx vitest run`。
