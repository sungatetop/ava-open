---
title: 管家接管智能体团队优化（Batch 0-3）交互验证报告
description: 对「管家接管智能体团队」优化（Batch 0-3，对应 ADR-013/ADR-017）在 dev.ps1 真实环境下重启后的完整交互验证记录，全部 4 个核心项 + 1 个回归项 PASS，含服务端落盘与日志证据；同日追加 ADR-018（手动建团 workdir_mode 选择）验证。
keywords: 管家, 智能体团队, 交互验证, ADR-013, ADR-017, ADR-018, workspace_path, workdir_mode, 成员ID清洗
author: AI 助手
date: 2026-12-19
updated: 2026-12-19
status: done
category: reports
---

# 管家接管智能体团队优化（Batch 0-3）交互验证报告

## 结论

**全部通过（5/5 PASS，0 FAIL）**。验证环境：`dev.ps1` 一键启动（Tauri 壳 + 边车 8765 + Vite 1234），数据根目录 `c:\workspace\SuperAI4\.ava-test`，admin 登录，全部走真实 LLM API（local 供应商），无模拟数据。验证完成后 dev.ps1 保持运行。

## 验证矩阵

| # | 验证项 | 依据 | 结果 | 方法 |
| --- | --- | --- | --- | --- |
| 1 | 成员可选模型（下拉选择与展示） | ADR-013 D2 | PASS | UI 建团表单逐成员选择模型 + team.json 落盘核对 |
| 2 | 成员名称清洗与去重 | ADR-017 D2 | PASS | 脏名称/重名/纯符号三组用例 + team.json member_id 核对 |
| 3 | workspace_root 运行互斥预检 | ADR-007 / ADR-017 D1 | PASS | team.json 注入 workdir_mode 后双团队先后启动 |
| 4 | 团队卡 workspace_path 只读绑定 | ADR-017 D1 | PASS | 管家建团卡片流：update_team 切换 workdir_mode 后核对落盘 |
| 5 | 回归：管家对话收发 | 常规回归 | PASS | 建团指令 → 多轮真实 LLM 回复 → 团队卡生成 |

## 证据明细

### 1. 成员可选模型（Batch 1）

- 建团弹窗每个成员行出现模型下拉，可选：`跟随默认` / `local:Qwen3.8-27B` / `volcengine:glm-5-4-261123`。
- 团队 A（`team-18f2a5ae8027d2e4`）team.json 落盘：成员「规划师Alpha」`"model": "local:Qwen3.8-27B"`、成员「执笔Gamma」`"model": "volcengine:glm-5-4-261123"`、未选择的成员无 model 字段。

### 2. 成员名称清洗与去重（Batch 2②）

落盘证据（`butler/conversation` 与 `teams/<team_id>/team.json`）：

- 脏名清洗：`"  张 三  "` → `member-张-三`；`"A/B·C·D 测试"` → `member-A-B-C-D-测试`（团队 B `team-18f2a5ec9303e824`）。
- 重名去重：两名「张三」→ `member-张三` + `member-张三-2`（团队 C `team-18f2a6116caef3ec`）。
- 纯符号拒绝：团队 D（成员名 `"###"` / `"！！！"`）→ `POST /v1/agent-teams` 返回 **400**（日志 latency 3ms @12:05:29），UI inline 横幅文案「创建失败：成员名称不能为空或仅含符号： "###"」，弹窗保持打开、未产生新 team.json。

### 3. workspace_root 运行互斥预检（Batch 2③）

UI/REST 建团不传 `workdir_mode`（缺省 `teams_subdir`，互斥豁免为**按设计行为**），因此采用 team.json 注入方式验证互斥门本身：

1. 停止两团队后，向团队 A / B 的 team.json 注入 `"workdir_mode": "workspace_root"`；
2. 团队 A 启动 → `POST /v1/agent-teams/team-18f2a5ae8027d2e4/start` **200**（日志 12:11:06，latency 469ms）；
3. 团队 B 启动 → `POST /v1/agent-teams/team-18f2a5ec9303e824/start` **400**（日志 12:11:29，latency 6ms，预检快速拒绝）；
4. UI 上浮错误文案：「启动失败：工作空间 E:\Ava-test3 已有运行中的『工作空间根』团队《验证-成员模型选择组》。同一工作空间同时只允许一个直连项目根的团队运行——请先停止该团队，或把本团队改为『团队子目录』模式。」（含对方团队名与两条出路，可行动）。

验证后两份 team.json 已还原（移除注入字段），两团队已停止。

### 4. 团队卡 workspace_path 只读绑定（Batch 2①）

真实管家链路（LLM 调用组队工具 → 成员卡 → 团队卡聚合）：

- 团队卡生成：名称「卡片绑定验证组」，pending，发卡绑定 `workspace_path = E:\Ava-test3`（卡上以只读样式展示，title 注明「发卡时绑定的工作区路径（只读）」）；
- 在卡上把工作目录从「独立团队目录」切到「直接工作空间」（触发 `PUT .../card action=update_team`）；
- 落盘终态（`users/<uid>/butler/conversation.jsonl`）：`workdir_mode = workspace_root`（已被 update 覆盖）而 `workspace_path = E:\Ava-test3`（未被改写）；
- 管家文字回复同步宣告：「workspace_path 绑定 Ava-test3（E:\Ava-test3，卡上只读）」。
- 服务端单测同步佐证：`routes/butler_tests.rs` L297/L306-326（update/cancel 不改只读绑定字段）。

验证后卡片已取消（cancelled），无遗留运行态。

### 5. 回归：管家对话收发

建团指令经真实 LLM 多轮执行（智能生成 → 成员卡 3 张 → 团队卡聚合 → 总结回复），对话流渲染正常，无丢消息/卡死。

## 附注与遗留

- **UI 不暴露 `workdir_mode` 于手动建团弹窗**：REST `CreateTeamBody` 支持该字段但前端弹窗固定缺省 `teams_subdir`（ADR-013 D3 缺省态）。互斥校验对 UI 手建团队不生效属按设计；如需 UI 手建也支持 workspace_root 模式，属新需求而非缺陷，可另立 ADR。
- 冲突预检的 butler confirm 链路（`ensure_workspace_root_available`，routes/butler.rs L657）已有单测覆盖（service_tests.rs L289/L307）；本次未重复做端到端 LLM 建团冲突注入，以 REST 权威门（start 400）+ UI 错误上浮实测为准。
- 本轮验证产生的 3 个测试团队（A/B/C）与 1 张已取消团队卡保留在 `.ava-test` 数据目录，不影响后续使用。

## 追加验证：手动建团 workdir_mode 选择（ADR-018，同日）

依据上一节遗留项落地 [ADR-018](../decisions/adr-018-manual-team-creation-workdir-mode-choice.md)，UI 手建弹窗补充「工作目录模式」两态选择，结果 **4/4 PASS**：

| # | 验证项 | 结果 | 证据 |
| --- | --- | --- | --- |
| 1 | 弹窗两态选择器 + hint/预览联动 | PASS | Step 1 出现「独立团队目录 / 直接工作空间」卡片选择；切到直接工作空间后 hint 变为「团队直接读写 … 工作区根（不建子目录）；同一工作区同时仅允许一个此类团队运行」，Step 3 预览行显示「工作目录： 直接工作空间 · E:\Ava-test3」 |
| 2 | 提交透传并落盘 | PASS | 团队 `team-18f2a7f1f18bd670`（验证-直连根-2）team.json 落盘 `"workdir_mode": "workspace_root"`；成员角色 planner/participant 正确 |
| 3 | workspace_root 团队启动 | PASS | `POST .../18f2a7f1f18bd670/start` → **200**（latency 336ms），UI「停止团队」态 |
| 4 | 第二个 root 团队互斥拒绝 | PASS | `POST .../18f2a7d36a7a73d0/start` → **400**（latency 6ms）；UI 横幅「启动失败：工作空间 E:\Ava-test3 已有运行中的『工作空间根』团队《验证-直连根-2》…」正确指向新团队 |

**过程中发现并修复一个真缺陷**：前端 api 层 `toCreateBody`（`api/agentTeams.ts` L185-209）做字段白名单重组，Modal 已发送的 `workdir_mode` 被丢弃，首轮落盘为空（缺省 teams_subdir）。修复为透传 `workdir_mode: input.workdir_mode`（缺省 undefined 由后端 serde default 接管），`npx tsc --noEmit` 通过后复测落盘成功。

收尾：团队 2 已停止；为制造互斥场景向废团队 team.json 的 `workdir_mode` 注入已还原。dev.ps1 保持运行。

**遗留项闭环（同日）**：
- **DELETE 团队接口复现正常**：对 `DELETE /v1/agent-teams/{team_id}` 实测两例均返回 200 `{"ok":true}`（路由注册于 main.rs L1996-1999，`ensure_owned` 按 `users/<uid>/teams/<id>` 目录判定）。前次会话中的 404 无法复现，链路无缺陷。
- **测试团队已清理**：验证-直连根-1（team-18f2a7d36a7a73d0）与验证-直连根-2（team-18f2a7f1f18bd670）均经 DELETE 接口删除。
