---
title: 智能体团队与管家模块交互检查报告（2026-12-21）
description: 对运行中的 ava 桌面客户端逐模块做端到端交互检查（智能体团队 / 管家 / 智能体广场 / 智能体编排 / 自动化 / 插件中心），并汇总截图证据与后端 API 实测结果。
keywords: 交互检查, 智能体团队, 管家, 智能体广场, 智能体编排, 自动化, 插件中心, 回归
author: AI 助手
date: 2026-12-21
status: done
category: reports
---

# 智能体团队与管家模块交互检查报告（2026-12-21）

## 检查环境

- 前端：Vite dev server `http://localhost:1234/`（dev 实例，沿用运行中窗口）
- 后端边车：`http://127.0.0.1:8765`（`AVA_HOME=c:\workspace\SuperAI4\.ava-test`，账号 `admin`）
- 驱动方式：Playwright（复用本机缓存的 chromium），预注入 `localStorage['ava.auth.session_token']` 复用登录态；截图脚本置于系统临时目录，未落仓库
- 截图目录：[assets/interaction-check-2026-12-21](file:///c:/workspace/SuperAI4/ava/docs/ava-harness/reports/assets/interaction-check-2026-12-21)

## 前端逐模块结果

| 模块 | 结论 | 现场事实 | 证据 |
| --- | --- | --- | --- |
| 欢迎引导 | 正常 | 首屏 5 步引导，「跳过引导」可关闭 | `00-onboarding.png` |
| SOLO 首页/对话 | 正常 | 侧栏 6 项齐全（对话/管家/智能体广场/智能体编排/自动化/插件中心）、SOLO/TEAM 切换；会话按工作空间分组（SeePlanet、默认工作空间、EngineeringModeling、SuperAI4、Ava-test3），含「加载更多（剩余 26 条）」 | `01-solo-home.png` |
| 智能体团队（TEAM 模式） | 正常 | 侧栏切为「发起同事群聊 / 创建智能体团队 / 同事群聊 0 / 智能体团队 28」；主区团队卡片含协作形态、智能体数、状态、日期与「进入」「删除团队」 | `02-team-mode.png` |
| 新建团队向导 | 正常（仅验证可打开，未提交） | 3 步向导：基础设置（名称/归属工作区/工作模式/任务主题）→ 成员选择 → 策略确认（头脑风暴/结构化辩论/苏格拉底教学/模拟会议/多智能体协作） | `03-team-create-modal.png` |
| 团队详情 | 正常 | 「冒烟-信件回流验证组 / 已完成 / 3 个智能体」；Tab：团队消息、成员执行流；右栏团队面板（负责人、协调模式、成员 3 人含模型 `local-Qwen3.8-27B`、任务看板 全部3/待办0/进行中0/已完成3、共识面板、轮次 1/10） | `03-team-detail.png` |
| 管家 | 正常（含真实 LLM 往返） | 中栏对话流 + 右栏工作台（0 运行中 / 最近任务 6 条已结算 / 产物 0）；发送「你好，简单介绍一下你现在能做什么」收到完整能力回复 | `04-butler.png`、`05-butler-reply.png` |
| 智能体广场 | 正常 | 「我的 13 / 全部 78」，13 个分类各 5；卡片含内置/使用徽标、简介、标签、默认工具集；无 502/503 降级提示 | `06-agents-square.png` |
| 智能体编排 | 正常 | 空态「暂无编排工作流」→「新建编排工作流」对话框 → 真实画布（React Flow 2 节点 1 连线，节点面板 10 分类，工具栏 返回列表/历史/环境/导出/保存/发布/执行，含小地图） | `07-orchestration.png`、`07-orchestration-create-dialog.png`、`07-orchestration-canvas.png` |
| 自动化 | 正常 | 「模板 9 / 我的 0」，分类 汇报2/资讯1/开发2/效率1/安全1，模板含触发周期（每日 18:30、每周五 17:30 等）与「使用模板」 | `08-automation.png` |
| 插件中心 | 正常 | 「插件 6 / 技能 6 / MCP 0」；已安装 1（学术研究插件 v0.1.0，已停用·全局·3 技能），市场可装 5 | `09-plugins.png` |

运行期监控：`console.error` **0**、`pageerror` **0**、HTTP `status>=400` 请求 **0**；未出现白屏、点击无响应、弹窗打不开。

## 后端 API 实测

| 端点 | 结果 |
| --- | --- |
| `GET /v1/agent-teams` | 200，28 个团队（collaboration 22 / meeting 2 / socratic 2 / debate 2，finished 26 + idle 2） |
| `GET /v1/agent-teams/{id}` | 200，主题、`coord_mode=flat`、成员清单完整 |
| `GET /v1/agent-teams/{id}/tasks` | 200，返回团队执行计划（turn 排期与分工） |
| `GET /v1/agent-teams/{id}/messages` | 200，消息流含 `session_start` 通知与子智能体消息 |
| `GET /v1/agent-teams/available-agents` | 200 |
| `GET /v1/butler/session` | 200，常驻会话 `0x1a2135792da-00000000`，`activation_error=null` |
| `GET /v1/butler/settings` | 200，预算/静默时段/开关齐备，当日 spend 有记录 |
| `GET /v1/butler/conversation` | 200，200 条记录 |
| `GET /v1/butler/roster` | 200，`revision=1505`，28 个 worker 全 `Settled`（无卡死态） |
| `GET /v1/butler/notices` | 200，7 条通知 |
| `GET /v1/agents` | 200 |
| `GET /v1/workflow/named` | 200，`[]`（空态） |
| `GET /v1/square/usage` | 400「当前账号不是企业账号」——广场计费对企业账号的限制，属预期业务规则 |

## 疑似缺陷与排除

1. **首屏侧栏点不动** —— 排除：实为「欢迎使用 Ava」引导遮罩拦截，新 profile 的预期行为；建议后续关注跳过入口的显眼程度。
2. **「立即创建」点击无响应** —— 排除：验证脚本在点击后立即执行关闭弹窗清理造成误判，复测弹窗正常。
3. **管家「进行中」判读** —— 排除：以页脚「进行中」子串判断任务状态产生假阳性，实际回复已完成（页脚已回到「Enter 发送 · Shift+Enter 换行」）。

## 数据残留

- 为验证画布临时创建的编排工作流（`ID: 75df1081`）已通过界面删除，列表恢复空态，`.ava/workflows` 未落盘文件。
- 团队创建向导仅打开未提交，未产生新团队；检查前 `agent-teams` 数量 28，检查后仍为 28。
