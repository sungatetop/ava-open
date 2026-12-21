---
title: ADR-002：主会话主循环改由 ava-harness 门面 AgentRuntime 执行，legacy 直调保留一个版本
description: 决定把 ava-server 主会话三类执行入口（一次性 run / resident / 续跑）的主循环实现缺省切到 ava-harness 门面 AgentRuntime，server 只注入端口与已解析产物；legacy 直调内核路径以 AVA_SESSION_DRIVER=legacy 保留一个版本作为回退窗口，压缩归属暂留宿主。
keywords: ADR, AgentRuntime, 门面采纳, session_run, AVA_SESSION_DRIVER, 装配归属, 压缩归属
author: AI 助手
date: 2026-12-21
status: accepted
category: decisions
superseded-by: adr-003-compaction-ownership-moves-under-driver.md, adr-004-retire-legacy-session-driver.md   # D4 由 ADR-003 取代，D1 由 ADR-004 取代；D2/D3/D5 仍有效
---

# ADR-002：主会话主循环改由 ava-harness 门面 AgentRuntime 执行

## 状态

已采纳（accepted）。生效范围：`crates/ava-server/src/session_run/driver.rs`（驱动选择与三类入口收敛）、
`crates/ava-server/src/assembly/runtime_ports.rs`（端口桥）、`crates/ava-harness/src/agent_runtime/`（契约扩展）。
配套方案与逐步落地记录见 [主会话采纳 AgentRuntime 实施方案](../ava-harness/solutions/agent-runtime-session-adoption-plan.md)。

## 背景

- 采纳前，主会话的三类执行入口**直接调用内核**：一次性 run（`session_run/mod.rs` 的 spawn 段）、
  resident（`run_resident_once`）、续跑（一次性 run 的 `prompt_too_long` 自愈与 `resident_self_heal`），
  分别直调 `run_agent_loop` / `run_agent_loop_resident` / `run_agent_loop_continue`。
- 三处的六要素装配（模型解析、工具面、上下文、`LoopConfig`、钩子、事件汇）由 server 命令式代码
  重复拼装：`session_run/mod.rs` 与 `assembly/mod.rs` 各自持有装配知识，`AssembledRun` 以六字段
  横向传递产物。新增采样参数/思考档位等配置时，需要同时改多处装配点。
- `ava-harness::AgentRuntime` 门面已落地并有端口化契约（`ProviderResolver` / `ToolSource` / `EventSink`），
  但当时只有子代理链路使用；主会话未采纳，门面路径因此缺少真实回归覆盖。
- 灰度事实：`AVA_SESSION_DRIVER=legacy|runtime` 在 S3/S4 期间两取值各跑全量 lib 测试
  （1531 passed）、并以 local 供应商完成浏览器交互回归；两驱动事件序列一致，差异只在「谁负责装配」。

## 决策

### D1 缺省走门面，legacy 只作显式回退

`SessionDriver::from_env()` 缺省、空值、未知值一律解析为 `Runtime`；仅显式
`AVA_SESSION_DRIVER=legacy` 才走宿主编排的直调路径。legacy 路径**保留一个发布版本**，
其删除是独立变更（不在本决策内），删除前不得新增 legacy 侧能力。

### D2 装配归属：门面装配，宿主注入端口

`LoopConfig` / `AgentContext` 在门面内装配，宿主只提供：
已解析产物（`AgentInput.resolved`，避免二次 `llm_stream`）、每 run 的 `history`（从 transcript 水合）、
`hooks`（审批/压缩/reminder/goal/slot 等业务钩子）、`config_overrides`（`facade_parts` 穷尽解构，
`LoopConfig` 新增字段会在编译期强制补齐）。宿主在门面成功返回后把 `AgentOutput.messages`
回写到自己的 `AgentContext`，`prompt_too_long` 自愈等后置逻辑不变。

### D3 工具面直传，不实现 `ToolSource`

主链路工具面是按会话态构建的 registry（含 MCP 热更、interactive、技能工具），经
`AgentInput.tools = Some(..)` 直通；server **不**实现 `ToolSource` 端口（避免复制同一逻辑）。
`ToolSource` 留给外部 SDK 使用方。

### D4 压缩归属暂留宿主，不注入 `CompactionFactory`

门面 `with_compaction` 在每次 run 把 `config.hooks.transform_context` 置为 `strategy.hook()`，
会整体覆盖宿主已组合的「压缩变换（内）+ hook 上下文注入（外）」。在门面提供
`transform_context` 组合能力前，宿主的压缩策略与缓存保持不变，门面不注入压缩工厂，
`assembled_run` 也不重复构造第二份策略缓存。

### D5 definition 切换重建实例

每次 run 传入 `history` 触发门面上下文重新水合，因此切换 agent/mode/team 时直接新建
`AgentRuntime` 实例即可，不新增 `set_definition`（零 harness 改动）。

## 备选方案与否决理由

| 方案 | 否决理由 |
| --- | --- |
| A 继续直调内核（不采纳门面） | 装配知识留在 server 且横向扩散，SDK 化（外部嵌入/多宿主复用）无路径；门面已存在却无真实回归覆盖，契约会继续漂移 |
| B 同一变更内直接删除 legacy 路径 | 缺线上回退窗口：门面路径刚转缺省，事件序列/压缩/审批链在真实长会话上的风险尚未积累，一旦出问题只能回滚发版 |
| C 同步收敛压缩归属（注入工厂 + 删 server 缓存） | 按 D4 所述会整体覆盖 `transform_context` 组合，导致 hook 上下文注入失效（语义倒退）；正确做法需先给门面加「组合宿主 transform_context」能力，属独立变更 |
| D 让 server 实现 `ToolSource` 供门面装配工具面 | 需把会话态 registry 构建逻辑复制/搬迁一份到 `ToolSource` 实现，等价性风险高于直传，且 MCP 热更与 interactive 依赖宿主状态 |

## 后果

- 正面：主会话与子代理共用同一条装配与执行路径，六要素装配只有一处实现；门面契约获得主链路
  真实回归覆盖（每个 `cargo test -p ava-server --lib` 都会跑门面路径）；宿主装配代码的增长点从
  「多处拼接」收敛为「端口 + overrides」。
- 负面：驱动层短期存在两条路径（legacy 直调分支），`session_run/driver.rs` 的 `match` 分支需同步
  维护；压缩归属仍双处（宿主策略 + 门面无工厂），`AgentRuntime::context_usage`/`compact_context`
  在主会话不生效；验收标准中「server 内主会话对 `run_agent_loop*` 直调为 0」在 legacy 删除前不成立。
- 待办：① 一个发布版本后删除 legacy 分支与 `AVA_SESSION_DRIVER`（含本 ADR 的 supersede 或补充）；
  ② 门面提供 `transform_context` 组合能力后收敛压缩归属（工厂 + 删除宿主侧策略缓存）。
- 触发重新审视：主会话出现只有 legacy 能复现的行为差异；或门面 `AgentInput` 契约无法表达新的宿主定制；
  或删除 legacy 前累计的交互回归暴露门面语义缺口。

## 验证方式

| 项 | 命令 | 判据 |
| --- | --- | --- |
| harness 契约 | `cargo test -p ava-harness` | 全绿（含 `agent_runtime` 契约单测：`opening` 优先、`tools` 直传、`overrides` 生效） |
| 门面路径回归 | `$env:AVA_SESSION_DRIVER="runtime"; cargo test -p ava-server --lib` | 与 legacy 同基线（1531 passed） |
| 回退路径回归 | `$env:AVA_SESSION_DRIVER="legacy"; cargo test -p ava-server --lib` | 同上 |
| 驱动选择 | `cargo test -p ava-server --lib -- session_run::driver` | 缺省/空/未知 → `Runtime`；`legacy` → `Legacy` |
| 真实链路 | `.\dev.ps1`（缺省 runtime）+ 浏览器 `http://localhost:1234/` + local 供应商 | 普通问答流式完成；工具调用（`ListDir`）工具卡与结果正确；刷新后历史完整 |
| 静态检查 | `cargo clippy -p ava-server --all-targets` | 无新增告警 |
