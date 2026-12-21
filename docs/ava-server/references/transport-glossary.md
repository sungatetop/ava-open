---
title: 传输面术语表（边车 / stdio JSON-RPC / 桥）
description: 统一 ADR-009 与 sdk-jsonrpc-stdio-plan 讨论中的传输相关术语——主链路、传输适配器、SDK stdio 面、ACP stdio 面、Tauri 桥、反向请求、双模式开关——避免“边车”“协议”“IPC”混用造成设计漂移。
keywords: 传输面, stdio, JSON-RPC, 边车, Tauri 桥, 术语表
author: AI 助手
date: 2026-12-19
status: done
category: references
---

# 传输面术语表

本表为 ava-server / ava-app 传输演进（ADR-009）相关设计、ADR、代码注释与评审的统一词汇。口语里的“换协议”“走 IPC”“去端口化”不进入决策文档，一律使用下列术语。

| 术语 | 定义 | 边界/不变量 |
| --- | --- | --- |
| **边车（sidecar）** | ava-app（Tauri 薄壳）spawn 的独立 `ava-server` 子进程，承载全部服务端能力。 | 进程边界本身不变（ADR-001 有效）；变更的只是其上的**互连面**（ADR-009）。 |
| **传输适配器（transport adapter）** | 把会话/审批/事件业务能力映射到某种传输形态的薄层：SDK stdio、HTTP/WS、ACP stdio 三者平级。 | 不含业务逻辑；业务能力只有一个实现（`SessionService` / Approver 公共层）。 |
| **主链路（primary link）** | 桌面生产形态下前端与引擎的实际通道，即 Tauri 桥后的 stdio JSON-RPC。 | dev/CI/浏览器验证不叫主链路，走 HTTP 面。 |
| **SDK stdio 面** | `AVA_SDK_STDIO=1` 激活的 NDJSON JSON-RPC 2.0 出口，不启动 HTTP listener。 | 既是桌面主链路，也是外部 SDK 宿主面；stdout 为纯协议通道，日志强制 stderr。 |
| **ACP stdio 面** | `AVA_ACP_STDIO=1` 激活的 ACP Agent 服务器出口（编辑器集成）。 | 标准协议面，与 SDK stdio 面平行、不复用传输代码；仅共享业务能力。 |
| **Tauri 桥（Tauri bridge）** | ava-app 主进程中把前端请求/事件源映射到 JSON-RPC 帧的薄桥接层。 | 只做请求/通知映射，不改 `api/*` 模块签名与 `SessionEvent` 契约；改动集中在 `client.ts` 与 5 处 WS 源。 |
| **反向请求（reverse request）** | 服务端主动发起的 JSON-RPC 请求（如 `approval/request`），宿主必须回 response。 | response 缺字段/非法枚举视为 `deny` 并记 stderr 警告；不超出既有审批超时上限。 |
| **托管子进程（managed stdio）** | 宿主 spawn 并负责生命周期收尾的 ava-server 子进程（对齐 OpenWorker 语义）。 | `shutdown` / stdin EOF → interrupt 活跃会话 → abort 泵 → exit 0；信任管道、无 token。 |
| **双模式开关（transport mode switch）** | 桌面壳/边车通过环境变量选择传输形态的开关。 | 生产桌面默认 stdio；dev/CI 默认 HTTP，可通过环境变量显式切换；行为在阶段 1 默认仍 HTTP。 |
| **stdout 纯净性（stdout cleanliness）** | SDK stdio 模式下 stdout 出现的每一行都必须是合法 JSON-RPC 帧。 | tracing 与一切库直写 stdout 的路径必须收口到 stderr；为阶段 0 验收硬指标。 |
