---
title: ava-providers 文档入口
description: ava-providers crate 的文档导航，涵盖供应商线协议适配、模型能力声明与请求渲染的决策与方案索引。
keywords: ava-providers, 文档索引, 供应商适配, 能力声明, 线协议
author: AI 助手
date: 2026-12-20
status: done
category: references
---

# ava-providers 文档入口

`ava-providers` 负责「中立请求语义 → 各供应商线协议」的渲染与解析。文档按六分类归档（`design/`、`decisions/`、`plans/`、`solutions/`、`reports/`、`references/`），当前已落地的分类如下。

## 决策（decisions/）

| 编号 | 结论 | 状态 |
| --- | --- | --- |
| [ADR-001](decisions/adr-001-thinking-format-per-route.md) | 思考开关的线协议形态按路由声明（`ThinkingFormat` 枚举），不在 adapter 内硬编码 | accepted（D7 已被 ADR-002 替代） |
| [ADR-002](decisions/adr-002-thinking-format-auto-detect.md) | `thinking_format` 由模型测试时自动探测写入（`reasoning_tokens` 信号），前端不做手选下拉 | accepted |

## 解决方案（solutions/）

| 文档 | 内容 |
| --- | --- |
| [thinking-format-impl-plan.md](solutions/thinking-format-impl-plan.md) | ADR-001 的三阶段实施步骤：契约与渲染 → 能力表与装配 → 前端暴露 |

## 阅读顺序

1. 先读 [ADR-001](decisions/adr-001-thinking-format-per-route.md) 的背景与决策，理解为什么思考形态必须按路由声明；
2. 再读 [ADR-002](decisions/adr-002-thinking-format-auto-detect.md)，理解 `thinking_format` 如何自动确定（测试时探测、来源优先级、前端只读）；
3. 实施方案的契约与渲染部分见 [thinking-format-impl-plan.md](solutions/thinking-format-impl-plan.md)；
4. 涉及 AI 审核闸门的语义与超时取舍，见 [ava-server ADR-020](../ava-server/decisions/adr-020-auto-review-gatekeeper.md)。

## 维护约定

- 新增供应商适配器若引入**新的思考线协议形态**，先在此目录写 ADR 扩展 `ThinkingFormat`，不得在 adapter 内私加分支。
- 模型能力表（`ModelCapabilities`）每新增一个 per-route 兼容性字段，须在 ADR 或方案中说明缺省值及其「写错时的可观测症状」。
