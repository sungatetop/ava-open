---
title: ADR-009 边车传输面演进：stdio JSON-RPC 作为桌面主链路与 SDK 面，HTTP/WS 保留为 dev/service 形态
description: ava-server 从「HTTP/WS 为唯一互连面」演进为「一个分发内核 + 多个薄传输适配器」：新增 NDJSON JSON-RPC 2.0 over stdio 面（对齐 dsh 线协议、OpenWorker 托管子进程生命周期），桌面生产默认走 stdio 消除 8765 暴露，HTTP/WS 保留为 dev/CI/service 模式；分三阶段落地。
keywords: ADR, stdio, json-rpc, transport, sidecar, SDK, dsh, openworker, 8765
author: AI 助手
date: 2026-12-19
status: accepted
category: decisions
supersedes: adr-001-sidecar-architecture.md
---

# ADR-009 边车传输面演进：stdio JSON-RPC 作为桌面主链路与 SDK 面

## 状态

已采纳（accepted）。生效范围：ava-server 传输装配（main.rs 分支 + `src/sdk/`）、ava-app Tauri 壳桥接（`src-tauri/` + `src/api/client.ts` 及 5 处 WS 源）。落地载体：[阶段 0 方案](../solutions/sdk-jsonrpc-stdio-plan.md)（已就绪未实施）。

## 背景

- ava 当前仅有两个传输形态：HTTP REST + WS（127.0.0.1:8765，`X-Ava-Token`）+ ACP stdio（`AVA_ACP_STDIO=1`，main.rs:352 起）。ava-app（Tauri）以固定端口 spawn ava-server，注入 `AVA_SERVER_HOST/PORT` 与 `AVA_EXTRA_ALLOWED_ORIGINS`（sidecar.rs:101-112）。
- 由此产生三类真实问题：浏览器 drive-by / 本机其他用户进程依赖 token 防御；端口抢占（dev.ps1 的 AddrInUse 老大难，规范 §8.2 有专节）；缺少跨语言 SDK 面。
- [sdk-jsonrpc-stdio-plan.md](../solutions/sdk-jsonrpc-stdio-plan.md)（2026-11-28，status: review）已给出完整设计（NDJSON JSON-RPC 2.0、`initialize`/`session/*`/`approval/request`、~1140 行三分阶段），但三周未落地，且 scope 只覆盖“SDK 出口”，未包含桌面主链路。
- 对照实测（2026-12-19）：
  - **OpenWorker**：桌面形态无端口，靠 Electron IPC → 主进程 → stdio 子进程；stdio 是 TS SDK 托管子进程的私有帧协议（PROTOCOL_VERSION 0.1），服务形态走 HTTP + PG。
  - **dsh desktop**：renderer↔引擎仍走 `host/` 的 HTTP(S) server + `api-gateway`，**没有**把 GUI 换成 stdio；stdio JSON-RPC 是 python/sdk 的外部宿主面。即「GUI 保留 HTTP 面 + 外部宿主独立 stdio 面」双面并存。
- 前端的端口与 token 均为三级运行时注入解析（`__AVA_HTTP__` → Vite env → 默认 8765；`__AVA_TOKEN__` → Vite env），`api/*` 模块签名与 `SessionEvent` 契约与传输解耦——换传输的改动面可控。
- 分层约束：ava-harness ADR-001（纯编排内核）与 ADR-004（port-based LLM/tools）已确立“transport 是适配器而非内核”；ava-app ADR-001（薄壳 + 边车）确立进程边界。本次不触碰这两条边界。

## 决策

### D1 一个分发内核，多个薄传输适配器

ava-server 的会话/审批/事件业务能力（`SessionService`、`SessionEvent`、Approver 公共层）保持单一实现；新增 stdio JSON-RPC 传输适配器，与 HTTP/WS、ACP stdio 平级。

### D2 三种传输面并存，激活方式沿用环境变量分支

| 形态 | 激活 | 定位 |
| --- | --- | --- |
| SDK stdio（NDJSON JSON-RPC 2.0） | `AVA_SDK_STDIO=1`（不启 HTTP listener） | 桌面生产主链路 + 外部 SDK 宿主（共用同一协议面） |
| HTTP/WS | 默认分支 | dev 浏览器验证（§8.2）、CI 冒烟、未来 web/service 部署 |
| ACP stdio | `AVA_ACP_STDIO=1` | 编辑器集成面 |

- 桌面生产（ava-app spawn）注入 `AVA_SDK_STDIO=1`；dev/CI/浏览器验证默认走 HTTP，`dev.ps1` 流程不变。
- **不删除 HTTP 面**：dsh 双面并存先例表明其与消端口不冲突。

### D3 线协议对齐 dsh、生命周期语义对齐 OpenWorker

- 线协议：NDJSON、每行一帧、JSON-RPC 2.0；方法族 `initialize` / `session/create` / `session/prompt` / `session/interrupt` / `shutdown`，通知 `session.event`（`SessionEvent` 原样透传）/ `events_dropped`，反向请求 `approval/request`；id 约定 `req_<uuid>`；错误码 `-32700/-32601/-32602/-32603`（详见方案 §4）。
- 生命周期：子进程由宿主托管；`shutdown` 或 stdin EOF → interrupt 活跃会话 → abort 泵 → exit 0；stdout 为纯协议通道（tracing 与全部日志强制 stderr）；凭据在宿主/应用进程解析，不进协议面。

### D4 Tauri 桥保持前端契约不变

- 桥只做两件事：REST 请求映射为 JSON-RPC 请求、`session.event` 等通知映射为前端事件源；前端适配集中在 `client.ts` 与 5 处 WS 使用点（`events.ts`、`api/sttRealtime.ts`、`store/orchestrationStore.ts`、`store/updateStore.ts`、`utils/browserPage.ts`）。
- `api/*` 模块签名、`SessionEvent` 前端镜像契约、zustand domain stores 不变。

### D5 安全边界如实声明

stdio 消除的是「本机监听端口」这一类暴露：浏览器 drive-by 访问、本机其他用户/进程触达、端口抢占。**不防御同用户恶意软件**（可读子进程环境、可注入管道），文档与评审不得宣称“stdio 更安全”。

### D6 ACP stdio 与 SDK stdio 不共用传输代码

ACP 是标准协议面、SDK 是自有契约面，二者平行、不复用模块代码；仅共享会话/审批业务能力与 Approver 公共超时层（方案 §9 风险 3 的归属确认）。

### D7 三阶段落地，每段独立可回滚

- **阶段 0**：原方案照搬落地（`src/sdk/` protocol→dispatch/events→approvals 三子阶段，~1140 行 + 测试），作为 SDK/生态交付物先被脚本宿主验证；
- **阶段 1**：Tauri 桥 + 双模式开关（默认仍 HTTP，桌面行为零变化）；
- **阶段 2**：桌面生产默认 stdio（`AVA_SDK_STDIO=1`），HTTP 转为 dev/service 显式启用。

## 备选方案与否决理由

| 备选 | 否决理由 |
| --- | --- |
| **A. 主链路一步换 stdio（不进阶段 0/1）** | 协议层未经任何宿主验证即承担全量前端流量，回归面 = 整个前端；不采纳 |
| **B. 只做 SDK stdio 出口、桌面维持 8765** | 无法达成「消除 8765 攻击面」主目标；端口抢占与浏览器暴露依旧 |
| **C. 彻底删除 HTTP/WS 面** | 牺牲 §8.2 浏览器验证工作流、CI 冒烟与未来 web/service 形态复用；dsh 双面并存证明无必要 |
| **D. 对齐 OpenWorker 私有帧而非 JSON-RPC 2.0** | 无标准生态（dsh python/sdk、既有方案均按 JSON-RPC 2.0）；私有帧把互操作成本转嫁给每个宿主 |
| **E. 合并 ACP stdio 与 SDK stdio 为同一传输** | 两者协议语义不同（ACP 面向编辑器、标准 JSON-RPC 语义差异大），合一会同时污染两个契约面 |

## 后果

- 正面：桌面形态不再监听本地端口（消除一类暴露面与端口冲突）；获得跨语言 SDK 面（计算机/CI/脚本宿主可驱动完整 harness）；协议面与 dsh 生态对齐，未来 Python/TS SDK 生成成本低；前端既有注入式端点解析被利用，改动集中在传输适配层。
- 负面：ava-server 多维护一个传输适配器及其契约测试；Tauri 壳新增桥接层需保证事件顺序与重连语义（stdio 单宿主独占管道，无快照重连，P2 的 `session/history` 才能补）；stdio 下多会话并发事件仅保证同 sessionId 内有序（方案 §9.4）。
- 后续待办：方案 §10 P2 项（`session/wait`、`session/history`、`session/resume`、Python SDK 包）；771→`WsApprover` 超时上移到 Approver 公共层（阶段 0-3 前置）。
- 触发重新审视：若阶段 0 验证发现 stdout 污染无法收敛、或审批反向请求在真实宿主中超时/阻塞语义不可接受，暂停阶段 1 并回退到「仅 SDK 面、桌面保留 HTTP」。

## 验证方式

- 阶段 0：`cargo test -p ava-server sdk::` 全绿（帧往返、pending 回填、并发 50 请求无串帧、坏行忽略、EOF 取消）；集成测试 `tests/sdk_stdio.rs` 用 local 供应商走通 `initialize→session/create→session/prompt→run_end→interrupt→shutdown` 并留存截图；`cargo test -p ava-server` 全量回归无影响；`tests/sdk_wire_snapshot.rs` 锁定 `session.event`/`approval/request` 帧形状。
- 阶段 1：Tauri 双模式开关下，HTTP 模式前端回归全绿；stdio 模式下浏览器开发流程与既有 `api/*` 契约不变。
- 阶段 2：桌面生产启动后 `Get-NetTCPConnection -LocalPort 8765` 无监听；前端全功能冒烟（对话、审批、事件流、stt 实时）通过。
- 关联修订：ADR-001 互连面条款由本 ADR 修订；`dev.ps1` / 规范 §8.2 需在阶段 2 同步更新（dev 走 HTTP、生产走 stdio）。
