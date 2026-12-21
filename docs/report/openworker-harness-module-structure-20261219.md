---
title: OpenWorker harness 模块结构梳理
description: 对 openworker/harness（Rust workspace）做分层模块结构梳理：workspace 成员与 crate 职责、runtime 核心引擎的模块分组、Rust/TS SDK 层、治理与存储服务化外围、以及非 Rust 目录，并给出与 ava 平台的分层对照。
keywords: OpenWorker, harness, 模块结构, openworker-runtime, harness-sdk, 架构梳理, Rust workspace
author: AI 助手
date: 2026-12-19
status: done
category: report
---

# OpenWorker harness 模块结构梳理

梳理对象：`c:\workspace\SuperAI4\openworker\harness`（克隆自 `andrewyng/openworker`，commit `5cc16c23`，2026-12-16）。
版本：workspace `0.1.0-beta.7`，edition 2021，rust-version 1.96，MIT，release 采用 `lto = "thin"` + `strip`。

## 1. 总览：一句话定位

一个 Rust 引擎（`openworker-runtime`）同时支撑两套 SDK：

- **Rust SDK（`openworker-sdk` / `harness-sdk`）**：可进程内嵌入，也可通过托管子进程 stdio 运行；
- **TypeScript SDK（`typescript-sdk`）**：Node/Electron 主进程托管 `openworker-harness` 子进程，浏览器只调应用自身 API；
- **共享服务形态**：`API nodes → PostgreSQL → Agent workers → 模型供应商`，工具经 execution/OpenShell sandbox → ToolRunner 执行。

概念层次：Agent（不可变定义：instructions/model/tools/policy）→ Session（持久会话）→ Turn/run → Model call → Tool。

## 2. Workspace 成员（Cargo.toml，17 个）

| 目录 | crate 包名 | 角色 |
| --- | --- | --- |
| `runtime` | `openworker-runtime` | **核心引擎**：agent loop、会话/状态、模型供应商、工具执行、沙箱、团队、权限、协议；另含 `openworker` 二进制 |
| `harness-sdk` | `openworker-sdk` | Rust SDK 门面 + `openworker-harness` 托管子进程二进制 |
| `tools-sdk` | `openworker-tools` | 合作方/应用自有 native tools 与 MCP provider 注册契约 |
| `guardrails` | `openworker-guardrails` | 应用侧内容检查（app-owned content checks） |
| `compliance` | `openworker-compliance` | 元数据证据契约（allowlist 投影，非 transcript 归档） |
| `security-adapters` | `openworker-security-adapters` | 可选受信任出站扫描器（非 agent 工具） |
| `git-broker` | `openworker-git-broker` | 可选受信任仓库适配器，禁止 agent 自带 URL/凭据/参数 |
| `artifacts` | `openworker-artifacts` | 不可变有界 artifact 字节存储（本地 FS，可选 S3/Azure） |
| `telemetry` | `openworker-telemetry` | 实例级 OpenTelemetry 埋点（默认不含内容） |
| `observability` | `openworker-observability` | 仅元数据的诊断录制存储与查询（SQLite/PG），含 `evaluations` 特性模块 |
| `store-postgres` | `openworker-store-postgres` | 可选 PostgreSQL `StateStore` 适配器（SQLite 仍为默认） |
| `server-reference` | `openworker-server-reference` | 小型 role/session 授权 HTTP 参考服务（REST + SSE） |
| `service-cli` | `openworker-service-cli` | `owcluster` CLI（部署计划、服务操作，JSON/NDJSON 输出） |
| `examples/notification-tools` / `device-tools` / `computer-tools` / `native-tools-runtime` | — | 原生工具 crate 示例与聚合运行时 |

非 Rust（无 Cargo.toml，归入第 7 节）：`typescript-sdk`、`console`、`service-ui`、`trace-viewer`、`task-desk`、`evals-conformance`、`desktop-starters`、`partner`、`release`、`tests`、`docs`、`examples`。

## 3. 核心引擎 `runtime/src` 模块分组

`runtime/src/lib.rs` 导出 60+ 模块，按职责可分为 9 组（体积数据取自 `src/` 文件大小，用于识别"胖模块"）。

### 3.1 运行时与会话状态（最重）

- `runtime.rs`（~266 KB，最大胖模块）：agent loop 与运行时编排；
- `store.rs`（~89 KB）：状态存储抽象 + SQLite 实现；
- `scoped_store.rs`（~11 KB）、`sqlite_teams.rs` / `sqlite_agent_team.rs` / `sqlite_assistant.rs` / `sqlite_compliance.rs` / `sqlite_observers.rs`：SQLite 按领域拆分的表实现；
- `conversation.rs`、`history_import.rs`、`replay_fixture.rs`、`loop_channel.rs`（含 `loop_channel/cache.rs`）；
- `turn_options.rs`、`budget.rs`、`compaction.rs`（上下文压缩）、`planning.rs`、`memory.rs` / `memory_management.rs`；
- `workspaces.rs`（含 `workspaces/http.rs`、`reference.rs`）、`attachments.rs`。

### 3.2 模型供应商

- `model.rs`（~58 KB）、`provider.rs`（~24 KB）、`provider_adapters.rs`、`provider_auth.rs`、`model_api.rs`；
- `anthropic.rs`、`chat_completions.rs`、`gemini.rs`、`inference_options.rs`；
- `connections.rs`（~50 KB：模型连接/凭据选择）、`bundle.rs`（coworker 捆绑配置）。

### 3.3 工具与执行

- `sandbox.rs`（~37 KB，仅非 Windows；Windows 用 `sandbox_unavailable.rs`）、`execution.rs`；
- `coding/`（9 文件：`files/git/manager/patch/processes/scoped_file/web/openshell_git/mod`）、`coding_handoff.rs` + `coding_handoff/`（`config/git/integrate/publication/transfer/workflow`，worktree 交接与发布）；
- `http_mcp.rs`、`servers.rs`、`skills.rs`、`assistant_tools.rs`、`tool_policy.rs`、`tool_images.rs`、`package.rs`。

### 3.4 权限与安全

- `permissions.rs`（~30 KB）、`resource_policy.rs`（~25 KB）、`runtime_safety.rs`（~30 KB）、`safety.rs`、`control.rs`；
- `audit`/合规由 `compliance_export.rs` + `openworker-compliance` 承担；
- 对应 `runtime_*_tests.rs` 大量安全/策略测试（`runtime_policy_tests.rs` 43 KB、`runtime_budget_tests.rs` 40 KB、`runtime_m2_tests.rs` 38 KB）。

### 3.5 团队与子 Agent

- 团队主干：`agent_team.rs`（~70 KB）、`team_coordination.rs`、`team_definition.rs`、`team_lifecycle.rs`、`team_placement.rs`、`team_service.rs`、`team_workspace.rs`（~28 KB）、`team_workspace_defaults.rs`、`team_briefing.rs`、`team_type_catalog.rs`、`teams.rs`；
- 子 agent：`subagents.rs`（~32 KB）。

### 3.6 集成与协议边界

- `integrations.rs`（~54 KB：memory provider / conversation sink 注册与投递）、`protocol.rs`（`PROTOCOL_VERSION = "0.1"`，`MAX_FRAME = 1 MB`）、`direct.rs` + `direct_macos.rs` / `direct_windows.rs`；
- `environment.rs` + `environment_client.rs` / `environment_openshell.rs`（~44 KB，OpenShell 执行环境）；
- `runner.rs`、`cli.rs`、`platform.rs` + `platform/windows.rs`、`io.rs` / `io_windows.rs`。

### 3.7 可观测与合规

- `runtime_observers.rs`、`runtime_accounting.rs`、`observation_links.rs`、`compliance_export.rs`；
- 重导出 `openworker_telemetry as telemetry`、`openworker_compliance as compliance`。

### 3.8 平台分支约定

- Windows 与非 Windows 在 `lib.rs` 用 `#[cfg]` + `#[path]` 切换：`io`/`io_windows.rs`、`sandbox`/`sandbox_unavailable.rs`、`direct_*`；`environment_openshell` 仅非 Windows。
- `runtime` 默认特性：`guardrails`、`compliance`、`attachments`；可选 `compliance-export`、`test-fixtures`、`workspace-reference`。

## 4. SDK 层

### 4.1 Rust SDK `harness-sdk`（包名 `openworker-sdk`）

特性：`default = [guardrails, compliance, otlp, attachments]`，可选 `recording`、`evaluations`、`evaluation-export`、`recording-postgres`、`security-adapters`、`test-support`。

源码组织（`harness-sdk/src/`）：

- `lib.rs`：门面与重导出，`EmbeddedConfig::{Local, Host}`、`StdioConfig::{Local, Host}`；
- `agents/`（`mod.rs` 友好 API：`Agent::new().instructions().default_model().tools().planning().memory().scheduling()`，对齐 OpenAI Agents SDK 形态 + Deep Agents 声明式 subagent/inturrupt_on；含 `agent_team.rs`、`bundle.rs`、`coding.rs`、`compile.rs`、`harness.rs`、`session.rs`、`team.rs`、`presets/coding-v1.json`）；
- `host*.rs` 系列（`host`、`host_catalog/conversations/development_tools/evals/evaluations/evidence/journal/judge/labels/named_lifecycle/named_types/observability/past_runs/runs/trends/watch`）：宿主侧各能力面；
- `evals.rs` / `easy_evals.rs` / `evaluate.rs` / `eval_cli.rs` / `scoring.rs` / `dataset.rs` / `evaluation_export.rs` / `trends.rs` / `look_back.rs`：评估体系；
- `recording.rs`、`instrumentation.rs`、`service.rs` / `service_observability.rs`、`transport.rs`、`driver.rs`、`providers.rs`、`provider_callbacks.rs`、`application_tools.rs`、`callbacks.rs`、`mcp.rs`、`acp.rs`（+`acp/board.rs`、`updates.rs`，Windows ACP 集成）、`desktop.rs`、`cli.rs`、`session_upgrade.rs`、`definition_error.rs`；
- 二进制：`openworker-harness`（`src/main.rs`，托管子进程入口，集成经 `cli::main_with_integrations` 编译进可执行文件）、`sdk-test-host`（测试用）。

### 4.2 TypeScript SDK `typescript-sdk/src`

- 入口/传输：`index.ts`（~74 KB，`Harness.start / Harness.connect`、Agent/Session/Run 声明）、`transport.ts`、`service.ts`（~41 KB）、`config.ts`、`runtime-package.ts`、`version.ts`；
- 类型与能力：`types.ts`、`coding.ts`、`coding-presets.ts`、`memory.ts`、`mailroom.ts`、`attachments.ts`、`integration-options.ts`、`local-openshell.ts`、`safety.ts`、`team-placement.ts`；
- 评估/观测：`evals.ts`、`easy-evals.ts`、`evaluate.ts`、`eval-cli.ts`、`dataset.ts`、`scorers.ts`、`run-record.ts`、`attempt-output.ts`、`observability.ts`（~84 KB）、`evaluation-export.ts`。

## 5. 治理 / 安全外围 crate

| crate | 关键约定（来自 `lib.rs` 首部注释） |
| --- | --- |
| `guardrails` | 配置是数据而非模型授权；`detectors/engine` 模块；`HandlerRef`；上限 `MAX_TEXT 128_000` / `MAX_MATCHES 256` / `MAX_RULES 32`；导出 `fragments/apply/apply_scoped/observe` |
| `security-adapters` | `Protocol::SelectedContext \| PrismaAirs{profile}`；`Credential::resolve() -> Zeroizing<String>` |
| `git-broker` | `Broker::new(root, grant)`；依赖 `coding_handoff::git::{Bundle, Export}` 与 `coding_handoff::publication::{branch, Grant, Outcome, Publication, Repository}`；仅 `cfg!(unix)`；不确定 push 不自动重试 |
| `compliance` | `Config{ retention_days=30, max_pending_events=10000 }`、`Query` |
| `artifacts` | `MAX_SIZE 64 MB`、`CHUNK 1 MB`；不可变、有界；`filesystem` + 可选 `s3`/`azure` |
| `tools-sdk` | `ToolDescriptor{qualified_name, description, input_schema, version}`、`ToolOutput{data, images}`、`ToolImage{mime_type, base64}`、`ToolError{code, message}`；可选 live-state 钩子 `model_context`（4 KB/工具、16 KB 总量）、`turn_finished` 默认 `revoke` |

## 6. 存储、服务化与可观测

- **存储**：`store-postgres`（模块化表：`agent_team(WorkspaceJob)`、`app_agents`、`artifacts`、`assistant`、`auth`、`compliance*`、`controls`、`db`、`environments`、`eval_*`、`evals`、`guardrail_query`、`ingress`、`input_attachments`、`input_safety`、`managed_agents`、`model_registry`、`observers`、`operations(OperationalSnapshot)`、`pools`、`run_query`、`sdk_host`、`service*`、`service_team_*`）；`Config` 故意无 `Debug`，TLS 默认强制，`LoopbackPlaintext` 仅评估用。
- **参考服务** `server-reference`：小型 role/session 授权 HTTP 适配器（非物理租户隔离、不替代 stdio 协议、不启动本地工具）；模块 `agent_teams`、`app_agents`、`artifacts`、`authorization`、`compliance_catalog`、`conversation`、`eval_*`、`evals`、`git_access`、`http`、`kubernetes`、`managed_agents`、`management`、`model_registry`、`operations`、`readiness`、`recording*`、`repository_access`、`service*`、`workspace_api`。API 每 250ms 轮询 PG，客户端收 SSE；worker 独立 claim 会话、续 lease、优先处理审批/取消。
- **可观测**：
  - `observability`：仅元数据不可变步骤 + SQLite/PG 适配器 + 有界独立写入器；模块 `query/sqlite/summary/writer/postgres`，`evaluations` 特性展开为 `benchmark/conversation/dataset/evaluations/experiment/file_scorers/judge/past/run_record/run_summary/scorers/trend/watch`；
  - `telemetry`：实例级 OTel traces/metrics/logs，默认关闭；`accounting(ModelPurpose, TokenUsage)`、`attributes`、`config`、`observation(Gauge, Observation)`、`otel`、`otlp`、`metadata_attribute`；HTTPS 强制（loopback 例外），可指向 Langfuse；
  - 执行状态库与录制库**相互独立**。

## 7. 非 Rust 目录

| 目录 | 说明 |
| --- | --- |
| `console` | 只读运维 UI（buildless HTML/CSS/JS + Node 20+ server），只调参考服务 HTTP API，无 DB/agent loop 权限 |
| `service-ui` | 服务管理 UI，调与 `ows` 相同的认证 REST API，不持有 PG/K8s/模型/OpenShell 凭据 |
| `trace-viewer` | 可选 turn trace 浏览器组件（`mountTurnTrace`），适配器调应用认证 API，不启动 agent/评估器 |
| `task-desk` | 单操作员任务台（提交任务、流式进度、审批/取消、导出 Markdown artifact），无第二个 agent loop |
| `evals-conformance` | 评估一致性用例（compare/dataset/file-checks/report） |
| `desktop-starters` | 桌面起步模板与验收脚本（`templates/electron-game-builder`、`tauri-game-builder`、`shared`，`create.mjs`、`live-acceptance.mjs`、`qualify-electron.mjs`） |
| `partner` | 自定义宿主与工具包指南（`MODEL-CONNECTIONS.md`、`COMPUTER-USE.md`、`build-sdk.mjs`） |
| `release` | 发布相关脚本/说明 |
| `tests` | 跨 crate 契约、fixtures、linux-client、support |
| `examples` | arcade、assistant、computer/device/notification-tools、expertbuddy、mixed、multi、native-tools-runtime、planner、quickstart、skilled、task-desk、team-lead、team-worker |
| 上游 `docs/harness/guides/` | alignment、architecture、attachments、aws/azure/gcp/railway、cluster-apps、compliance、deployment、desktop、edge-inspection、evals、guardrails、installation、observability、openshell、private-kubernetes、providers、reference、releases、server、sessions、streaming、subagents、tools、troubleshooting、upgrades |

## 8. 分层视图小结

```text
应用层（console / service-ui / trace-viewer / task-desk / desktop-starters / examples）
        │
SDK 层（harness-sdk: openworker-sdk + openworker-harness；typescript-sdk）
        │
核心引擎层（runtime: antml loop / sessions+store / providers / tools+coding / teams+subagents /
            permissions+policy / protocol / integrations / environments）
        │
外围能力 crate（tools-sdk、guardrails、security-adapters、git-broker、artifacts、compliance）
        │
存储与观测（store-postgres、observability、telemetry）
        │
服务化（server-reference、service-cli/owcluster、release 部署）
```

## 9. 与 ava 平台的分层对照（可借鉴点）

| OpenWorker harness 做法 | ava 对应 | 备注 |
| --- | --- | --- |
| `runtime` 巨型引擎（`runtime.rs` 266 KB、`agent_team.rs` 70 KB、`store.rs` 89 KB） | `ava-harness` 拆成 `agents/tools/hooks/transcript/memory/mcp/skills` | OpenWorker 单文件偏胖，ava 拆分更细 |
| `harness-sdk` 做门面 + 独立 `openworker-harness` 子进程 | `ava-harness`（唯一边车）+ `ava-server` | ava 已按边车模式划分，与 TS SDK `managed_stdio` 一致 |
| `tools-sdk` 只提供工具注册契约，不含 agent loop | `ava-toolkit` + tools 模块 | 可借鉴 `ToolDescriptor` 版本化与 live-state 钩子上限约束 |
| `guardrails` / `security-adapters` / `git-broker` 作为独立可选 crate | 尚未拆出对应 crate | `git-broker`（"agent 不得自带 URL/凭据"）与 `guardrails` 值得作为独立治理 crate 借鉴 |
| `store-postgres` 可选 PG `StateStore`，SQLite 默认 | ava 目前 SQLite/PG 双支持情况需核对 | `Config` 无 `Debug`、TLS 强制默认是可借鉴的安全细节 |
| 执行状态库 vs 录制库 vs telemetry 三分离 | 无强对应 | 防止观测污染执行状态、避免把录制当审计/账本 |
| 团队原语集中在 `team_*` 多模块 + `agent_team` | `ava-harness/agents` 团队实现 | 已在前一份 Team 对比文档展开 |
