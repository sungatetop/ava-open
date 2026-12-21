---
title: ava 内核与工具系统分层 vs dsh / OpenWorker harness 对照分析
description: 基于三仓 2026-12-19 源码实测，对比 ava、deepseek-harness（dsh）、OpenWorker harness 在 crate/包分层、内核编排边界、工具系统契约与治理上的设计差异，给出 ava 可借鉴点与差距清单。
keywords: 分层对比, ava-harness, dsh, OpenWorker, 工具系统, AgentTool, ToolDefinition, Cordis, 插件化, crate 边界
author: AI 助手
date: 2026-12-19
status: review
category: report
---

# ava 内核与工具系统分层 vs dsh / OpenWorker harness 对照分析

> 口径：三仓均为本地实测源码（ava `ava/crates`；dsh `deepseek-harness/packages`；OpenWorker `openworker/harness`）。只写实现态事实，不做路线图承诺。

## 1. 三种整体分层范式

| 维度 | **ava（Rust workspace，20 crate）** | **dsh（TS monorepo，Cordis 插件）** | **OpenWorker harness（Rust workspace，17 成员）** |
| --- | --- | --- | --- |
| 分层手段 | Cargo crate 物理边界 + 依赖方向约束（rules §5.4） | Cordis 插件树：一切皆插件，无特权核心；profile/bundle 组合，注册即可逆 effect | Cargo workspace + 独立支撑 crate（治理/存储/服务分离） |
| 内核形态 | 单一纯编排内核 `ava-harness`（只依赖 `ava-providers`） | 拆为 `dsh-agent-loop`/`dsh-tools`/`dsh-session`/`dsh-scope`/`dsh-llm` 等核心包，经 Cordis context 组合 | 单一「上帝 crate」`openworker-runtime`（~60 模块，`runtime.rs` 266KB），SDK 是薄门面 |
| 编排边界 | `runner.rs` 纯编排器，零 poll，宿主经 listener/waterfall 钩子注入 | `dsh-agent-loop` 标准 driver；工具注册表拥有 dispatch/并发/取消 | `Runtime::dispatch(method, params)` 统一方法表（`session/create`、`team/resume`…），SDK 与协议面都汇到它 |
| 传输/宿主 | `ava-server` 边车（HTTP/WS），ADR-009 演进 stdio JSON-RPC | `host/` HTTP(S) + api-gateway；外部 python sdk 走 stdio JSON-RPC | TS SDK 托管子进程 stdio 私有帧；server-reference HTTP 服务可选 |
| 扩展模型 | 编译期 crate 依赖（toolkit → harness）+ 运行时 registry | 插件注册 + `ScopeKey` 作用域隔离 + disposer 撤销 | 编译期 native crate 注册 + MCP provider + coworker manifest 白名单 |
| 依赖治理 | 依赖收敛良好（harness 仅 `ava-providers`）但 `ava-server` 是 15 依赖上帝 crate | 包粒度细，按能力拆 ~55 个包 | `runtime` 极胖，但治理能力外置成 11 个独立 crate |

**判断**：三者是「内核收敛 / 插件组合 / 薄门面+胖内核」三种极端。ava 在**内核纯净度**上最接近理想形态（harness 只依赖 providers）；dsh 在**可组合性与作用域隔离**上最彻底；OpenWorker 在**治理能力外置**（guardrails/compliance/observability/artifacts 全是独立 crate）上最成熟。

## 2. ava 分层实测（与设计文档的偏差）

```
ava-providers（LLM 抽象 + 消息/流类型）
   ▲
ava-harness（纯 Agent Loop 内核，唯一 ava 内部依赖 = ava-providers）
   ├─ runner.rs       driver/turn/step 编排（零 poll，确定性边界注入）
   ├─ tool.rs         AgentTool 端口
   ├─ tools_exec.rs   preflight → 并行/顺序 → 落定
   ├─ waterfall.rs    Koa 式 listener 折叠（listener/*、hooks/{command,output}）
   ├─ agent_runtime/  inbox.rs（双分区队列）+ sink.rs（宿主落盘）
   ├─ agents/         bus/definition/host/multi_agent/registry/task_registry/team
   └─ compaction/ memory/ transcript/ mcp/ skills/ meter/
   ▲
ava-toolkit（内置工具 + registry.rs + exec_policy.rs + search_tool.rs + jobs/ sandbox/ agents/ a2a/）
   ▲
ava-server（边车 + assembly/{registry,tools,tool_search,provider,prompt,interactive} 装配层）
```

**与文档的偏差**：[tool-system-design.md](../../design/tool-system-design.md)（2026-10-13）描述的分层是「`ava-tools`（Tool trait/ToolMetadata/注册表 trait）→ `ava-harness/src/tool.rs` → `ava-toolkit`」；实测 crates 目录已无 `ava-tools`，其内容收敛为 `ava-harness/src/tools/`（`mod.rs` 头部注明「收敛自 ava-tools」）。

精确口径（详见 [工具系统代码核对](tool-system-code-verification-20261219.md)）：**契约与端口类型在内核**（`AgentTool`/`ToolMetadata`/`ToolRegistry`/`PermissionEngine`/`Approver`），**策略实现不在内核**——服务端 `sessions/mode/engine.rs` 的 `SessionPermissionEngine` 与 `bridges/approval.rs` 承载实际判定，CLI 另有一套 `RuleEngine`。即内核只有声明、没有策略；与 dsh（工具系统独立包，pipeline/guard 在 core/tools）、OpenWorker（tools-sdk 为外部契约 crate）的差异在于「契约住在内核 crate」，而非「策略住在内核」。

## 3. 内核编排与扩展点对照

| 能力 | ava | dsh | OpenWorker |
| --- | --- | --- | --- |
| 钩子/事件组合 | `waterfall::fold`（listener 自外向内包裹终端，短路 + 改写输入）+ `hooks/` 命令式钩子 + `agent_runtime::sink` 落盘 | Cordis typed events + `tools/pre-execute`、`tools/post-execute` 等 waterfall 事件 | 集成回调 + `Dispatch` 方法分派；观测/合规走独立 crate |
| 队列/插话 | `Inbox` 双分区（next-step / next-turn），取消检查之后 claim，keepInbox 语义 | `session` 包持久化历史；`agent-loop` 驱动 turn | `session/steer` 方法；状态存储 SQLite/PG |
| 作用域隔离 | 无通用 scope 库；agent preset 工具面在 server 装配层做 | `dsh-scope`：子 scope 继承近者优先、祖先可观测、disposer 释放；`AgentToolRegistry.set(agent, names)` | coworker bundle 白名单即选择；`tool_policy` operator 覆盖 |
| 内核可测试性 | 全 mock（无重依赖，靠端口注入） | Cordis 可替换各插件 | 极胖 runtime，单测受体积拖累 |

## 4. 工具系统对照

### 4.1 契约形态

| | ava `AgentTool` | dsh `ToolDefinition` | OpenWorker `ToolDescriptor` |
| --- | --- | --- | --- |
| 模型可见 schema | `definition()` 仅投影 name/description/parameters | `schemas()` 白名单投影，回调不进 wire | `{qualified_name, description, input_schema, version}` |
| 输出契约 | `AgentToolResult{content, details, terminate, added_tool_names}`，无 canonical value 校验 | `ToolOutputDefinition{schema, render, presentationMeta}` 强制校验 | `ToolOutput{data, images}` + `ToolError{code, message}` |
| 呈现 | `ToolPresentation` 枚举（Todos/Deliverables/SubagentDone/TaskCreated/TaskEnd/SubagentUsage）由工具在 details 声明，宿主不特判工具名 | `presentCall/presentResult` 纯函数（可 replay） | 无（UI 由宿主自行处理） |
| 超时/并发 | 全局 `ToolExecutionMode` + 工具覆写；**无 per-tool 超时** | `timeoutMs` + timeout-policy guard；`isConcurrencySafe` 纯分类器 | 权限/资源策略（`resource_policy`、`permissions`） |
| 按需装配 | `tool_search` 工具 + `loaded` 集合（下一轮下发） | PTC registry / deferred tools | coworker manifest 列出即选中，无自动可见 |

### 4.2 执行管线

- **ava**（`tools_exec.rs`）：落盘公告 → preflight（查找/取消/`before_tool_call`/参数归一化）→ 并行或顺序分区执行 → `after_tool_call` → 按模型序落定 toolResult → 解析 `added_tool_names`。无「单调守卫」概念——钩子可放行前序收紧的调用。
- **dsh**（`core/tools/src/pipeline.ts`）：入参物化/冻结 → `tools/pre-execute` waterfall → 注册的 `ToolGuard`（只能收紧）→ `tools/execute` around → 工具体（deferContext/concludeTurn）→ `projectContent` → `tools/post-execute`（accept/block）→ `finalizeContent` → `tools/result` 不可变结果。
- **OpenWorker**：`runtime` 内执行 + `permissions` / `tool_policy` 分类门控；执行边界交给 OpenShell sandbox + 独立 `ToolRunner` 二进制（内置工具在沙箱内，应用回调在应用进程）。

## 5. 治理与外围能力的外置程度

| 能力 | ava | dsh | OpenWorker |
| --- | --- | --- | --- |
| 内容护栏 | 无独立 crate（审批在 `ava-harness::tools::permission`） | `guard/`（repeat-tool-reminder、timeout-policy） | `openworker-guardrails`（detectors/engine，配置是数据） |
| 合规/证据 | 无（审计散在 server） | 有 hooks/telemetry 包 | `openworker-compliance`（allowlist 元数据投影） |
| 可观测/遥测 | `ava-telemetry` crate | `telemetry` 包 | `openworker-observability` + `openworker-telemetry`（又拆两个 crate，默认不含内容） |
| 外部工具契约 | 无独立契约 crate（`AgentTool` 在 harness 内） | `dsh-tools` 契约 + native/PTC 两套 executor/registry | `openworker-tools`（tools-sdk：仅契约、不含 loop/permission，明确未发 crates.io） |
| 沙箱 | `ava-sandbox` + 三平台 sandbox crate | `sandbox/` 包 | `execution`/`environment`/OpenShell；Windows 下 `sandbox_unavailable` |
| 存储 | 会话持久化走 `ava-harness::transcript`（文件 jsonl） | `session-store` 等包 | `store-postgres` 可选，默认 SQLite |

## 6. 结论与可借鉴点

1. **ava 内核边界总体健康**（harness 仅依赖 providers、全 mock 可测），但 `ava-tools` 并入 `ava-harness::tools` 后，工具契约/元模型/权限端口类型坐落在内核 crate（策略实现在 server 与 CLI，且两套规则系统互不复用）——对照 OpenWorker 把 `tools-sdk` 做成独立契约 crate、dsh 把 tools 拆成独立包，建议评估是否重新外提（至少把 `PermissionEngine`/`Approver`/`ToolMetadata` 与孤儿 `RuleEngine` 收敛到单一可复用边界）。
2. **dsh 的 `dsh-scope` 多 scope 继承过滤**是 ava 在多 agent / 插件化前的正确性缺口（现有 agent preset 工具面只在 server 装配层做）。
3. **dsh 的单调守卫（ToolGuard 只能收紧）+ 输出 schema 校验 + per-tool 超时**是 ava 工具管线的三个结构性差距，若引入插件生态需优先补。
4. **OpenWorker 的治理外置与「契约 crate 不含 loop/permission」原则**可作为 ava 拆分 `ava-server` 上帝 crate 的参照（compliance/observability/artifacts 当前无独立边界）。
5. **工具呈现**：ava 用 `ToolPresentation` 枚举声明、宿主不特判工具名，方向正确；对比 dsh `presentCall/presentResult` 纯函数可 replay，ava 可把呈现投影再纯函数化为后续 generative-ui 铺路。
