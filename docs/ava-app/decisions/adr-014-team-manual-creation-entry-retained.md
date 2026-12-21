---
title: ADR-014：团队创建保留手动弹层入口，与管家消息流卡片双入口并存
description: 明确 ADR-013 D1「W1 弹层向导废弃」的边界——被废弃的仅是管家侧新向导方案，团队页既有手动创建弹层（CreateAgentTeamModal）作为用户显式建团入口长期保留，两条创建路径并存且共用同一建团服务。
keywords: ADR, 团队创建, 手动入口, CreateAgentTeamModal, 双入口, ADR-013
author: AI 助手
date: 2026-12-15
status: accepted
category: decisions
---

# ADR-014：团队创建保留手动弹层入口，与管家消息流卡片双入口并存

## 状态

已采纳（accepted）。生效范围：`ava-app` 团队创建交互边界与文档表述。落地载体：既有 `CreateAgentTeamModal`（团队页与侧边栏两处入口，见 `AgentTeamView.tsx` / `TeamSidebarPanel.tsx`）**保持不变**；管家侧消息流卡片路径见 [阶段 B 实施方案](../solutions/butler-team-stage-b-impl-plan.md)。

## 背景

- [ADR-013](adr-013-team-creation-message-flow-and-contract.md) D1 裁定管家组队改为消息流逐一成员卡片，原文含「W1 弹层向导废弃，组队过程全部收敛进对话流」。该处的 W1 指 [阶段 A 实施方案](../solutions/butler-team-stage-a-impl-plan.md) §3 规划中**尚未实施**的 `ButlerTeamWizard.tsx`（管家悬浮窗内的新向导）。
- 实际代码中团队创建入口有两个，且都指向既有的 `CreateAgentTeamModal`：`AgentTeamView.tsx` 的「创建团队」按钮与 `TeamSidebarPanel.tsx` 的「创建智能体团队」快捷操作。该弹层是用户**不经过管家**直接建团的唯一路径。
- 文档收尾时（2026-12-15）曾把 ADR-013 D1 表述引申为「`CreateAgentTeamModal` 待管家组队稳定后清理」，与用户要求「团队创建需要保留用户手动创建入口」冲突。用户原话：「团队创建需要保留用户手动创建入口」。
- 两条路径共用同一服务端建团能力（`AgentTeamService::create`，REST `POST /v1/agent-teams`），无第二套建团逻辑。

## 决策

### D1 手动弹层入口长期保留

`CreateAgentTeamModal` 及其两处入口（团队页、侧边栏）**不得因管家组队上线而删除或隐藏**。其定位是「用户显式建团」的稳定入口，与管家组队是并列的两条路径，不存在先后淘汰关系。

### D2 仅管家侧新向导废弃

ADR-013 D1 的废弃对象严格限定为阶段 A 规划中的 `ButlerTeamWizard.tsx`（管家悬浮窗内新增向导，从未实施）。该组件不再实施，但该决定不波及团队页既有弹层。

### D3 双入口共用同一建团契约

两条路径最终都走 `AgentTeamService::create` + `start`；角色组合校验（`validate_role_composition`）与运行互斥（ADR-007）等服务端约束对二者一致生效。差异只在**交互形态**（弹层一次性配置 vs 消息流卡片逐步确认），不在契约。

## 备选方案与否决理由

1. **只保留管家消息流路径，下线手动弹层**：否决——用户明确要求保留手动入口；且管家路径依赖会话与 LLM 可用性，下线弹层会让「不想经管家、直接精确配置建团」的场景无路可走。
2. **只保留手动弹层，撤回管家组队卡片**：否决——与 ADR-013 D1 已验收成果冲突（组队过程可见、可中途干预是用户明确诉求），且阶段 B 已实现并验收通过。
3. **保留双入口但让弹层只读、引导到管家**：否决——弹层的价值正是「不经 LLM 的确定性配置」，改成引导页等于变相下线。

## 后果

- 正面：用户建团方式可选（对话式组队 / 表单式精确定义）；管家侧故障不影响建团能力；不必回滚任何已验收成果。
- 负面：
  - 两套 UI 需同步维护同一契约（角色组合规则、`max_turns` 语义、工作空间选项）；任一侧契约变更必须同步另一侧，否则出现"弹层能建、卡片建不了"类偏差。
  - 前端存在两份角色校验实现（`createAgentTeamMeta.tsx` 的 `MODE_REQUIREMENTS` 与后端 `TeamMode::role_requirements`），双入口下漂移风险高于单入口。
- 待办（追踪）：成员级 `model` 与 `workdir_mode` 两条路径的持久化现状（2026-12-19 核查）——`workdir_mode` 已在 `TeamDef` / `CreateTeamBody` / 卡片链路 / 弹层持久化（见 [agent-team-model-and-workdir-refactor-plan](../../ava-server/solutions/agent-team-model-and-workdir-refactor-plan.md) §8.1）；成员级 `model` 此前仅存在于卡片展示层，`TeamMember` / `CreateMemberBody` / `confirm_team_start` 透传与成员会话装配覆盖均未落地（同上 §8.2）。该差距会让弹层用户无法配置成员模型——属既有差距，非本 ADR 引入，须按该计划 §8.2 在**弹层与卡片两条路径同时补齐**（D2 全链路）。
- 触发条件：若弹层与卡片出现契约级不一致（同一配置一条路径成功、另一条失败），须立即比对本 ADR D3 并修复；若长期无人使用弹层，再议是否降级（需新 ADR，不得静默删除）。

## 验证方式

- 代码检查：`CreateAgentTeamModal` 仍被 `AgentTeamView.tsx` 与 `TeamSidebarPanel.tsx` 引用，无删除/隐藏改动。
- 交互验证：不经管家、直接在团队页用弹层建团 → 团队出现在列表并可启动（与服务端 `validate_role_composition` 一致）。
- 文档检查：本 ADR 与 ADR-013 D1 的边界表述一致，设计文档与阶段 A 方案不再出现「清理手动入口」类表述。
