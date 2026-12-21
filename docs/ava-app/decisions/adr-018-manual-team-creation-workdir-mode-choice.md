---
title: ADR-018：手动建团弹窗补充 workdir_mode 两态选择，缺省仍为 teams_subdir
description: UI 手动建团（CreateAgentTeamModal）补充工作目录模式选择以对齐管家团队卡能力，REST 契约不变，缺省 teams_subdir，workspace_root 选择附带互斥提示。
keywords: ADR, workdir_mode, 手动建团, workspace_root, teams_subdir, ADR-007, ADR-013
author: AI 助手
date: 2026-12-19
status: accepted
category: decisions
---

# ADR-018：手动建团弹窗补充 workdir_mode 两态选择，缺省仍为 teams_subdir

## 状态

已采纳（accepted）。落地载体：`ava/ava-app/src/components/agent-team/CreateAgentTeamModal.tsx`（选择器 + 提交字段）、`ava/ava-app/src/types/agentTeam.ts`（`AgentTeamWorkdirMode` + `CreateAgentTeamInput.workdir_mode`）。

## 背景

- REST `CreateTeamBody` 自始支持 `workdir_mode`（`routes/agent_teams.rs` L37，`#[serde(default)]`），wire 值 `teams_subdir` / `workspace_root`（`model.rs` L172-183）。
- 管家团队卡（`ButlerTeamSummaryCard`）已提供两态切换；手动建团弹窗此前固定缺省 `teams_subdir`，用户无法手建 `workspace_root` 团队（2026-12-19 验证报告 [ava-app-butler-team-takeover-verification-20261219.md](../reports/ava-app-butler-team-takeover-verification-20261219.md) 附注）。
- `workspace_root` 受 ADR-007 运行互斥约束：启动预检在服务端（`ensure_startable`），建团本身不预检。

## 决策

### D1
手动建团弹窗 Step 1 增加「工作目录模式」两态选择（独立团队目录 / 直接工作空间），提交始终携带 `workdir_mode`（含缺省值显式发送）；Step 3 预览与归属工作区 hint 随选择联动。

### D2
缺省保持 `teams_subdir`，不改变现有默认行为；`workspace_root` 选项文案明确标注「同一工作区同时仅允许一个此类团队运行」，互斥冲突经既有创建/启动 inline 错误横幅上浮，不新增前端预检。

## 备选方案与否决理由

- **仅在 workspace 下拉里混入「直接工作空间」伪选项**：否决——语义上 workdir_mode 与归属工作区是两个正交维度（ADR-013 D3），混入会造成状态组合歧义。
- **前端在创建/启动前预检互斥**：否决——互斥权威在服务端（存活集合判定，`conflict_with_snapshot`），前端镜像存活状态会引入竞态与双源真相。

## 后果

- 正面：手动建团与管家卡片能力对齐；`workspace_root` 团队可从 UI 全链路（建→启→互斥提示）走通。
- 负面：用户选择 `workspace_root` 后启动可能遇到互斥 400（预期内错误路径，文案已可行动）。
- 触发条件：若手动建团增加 workdir 相关第三种模式（如白名单根目录），需重开本决策。

## 验证方式

`npx tsc --noEmit` 通过；浏览器实测：弹窗出现两态选择、选「直接工作空间」建团后 team.json 落盘 `"workdir_mode": "workspace_root"`、双团队先后启动触发互斥 400 且 inline 横幅展示服务端文案。
