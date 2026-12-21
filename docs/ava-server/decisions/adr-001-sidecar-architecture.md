---
title: ADR-001 边车架构：服务端与客户端薄壳进程边界互连
description: ava-server 作为独立边车承载全部服务端能力，ava-app 仅 runtime spawn 边车（无编译依赖），HTTP/WS 为唯一互连面。
keywords: ava-server, ADR, 边车, sidecar, 职责边界, HTTP, WebSocket
author: AI 助手
date: 2026-10-15
status: done
category: decisions
---

# ADR-001 边车架构：服务端与客户端薄壳进程边界互连

> **部分修订（2026-12-19）**：本 ADR 中「HTTP/WS 为唯一互连面」一条由 [ADR-009](adr-009-sidecar-transport-dual-mode-stdio-jsonrpc.md) 修订——桌面生产主链路改为 stdio JSON-RPC，HTTP/WS 保留为 dev/service 形态。边车进程边界、`ava-app` 编译期零依赖两条结论不变。

## 状态

已采纳（立项即确立；M10 engine 移除后 server 成为引擎宿主的唯一载体）。

## 决策

- `ava-server` 是**独立边车二进制**（axum HTTP/WS），承载引擎装配、会话宿主、审批、记忆、渠道、多智能体等全部平台侧能力；
- `ava-app` 是 Tauri 薄壳，`src-tauri/src/sidecar.rs` 在 setup 阶段 spawn `ava-server` 子进程（注入 `AVA_SERVER_HOST/PORT`），窗口销毁时 kill；
- **编译期零依赖**：`ava-app` 不并入 Cargo workspace，server 不依赖 app；互连面仅 HTTP REST + WebSocket（`X-Ava-Token` 鉴权）。

## 后果

- 前端可脱离 Tauri 在浏览器（Vite dev server）独立验证；服务端可独立部署演进；
- 事件实时性依赖 WS 广播（`SessionEvent` 按 session_id broadcast），跨进程边界的事件契约须双向稳定（投影契约层正在收敛，见 [projection-contract-implementation-plan](../solutions/projection-contract-implementation-plan.md)）。
