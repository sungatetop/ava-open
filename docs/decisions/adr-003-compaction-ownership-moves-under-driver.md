---
title: ADR-003：压缩变换归属收敛到驱动层——门面组合宿主 `transform_context` 而非覆盖，宿主只保留上下文注入
description: 决定给 ava-harness 门面增加「组合宿主 transform_context」能力（压缩策略内层、宿主注入外层），并把压缩挂载点从 server 装配处搬到驱动层（runtime 由门面、legacy 由 driver），宿主侧仅保留 hook 上下文注入；取代 ADR-002 的 D4。
keywords: ADR, 压缩归属, transform_context, compose_transform_context, with_compaction, session_run, AgentRuntime
author: AI 助手
date: 2026-12-21
status: accepted
category: decisions
supersedes: adr-002-main-session-adopts-agent-runtime.md
---

# ADR-003：压缩变换归属收敛到驱动层

## 状态

已采纳（accepted）。取代 [ADR-002](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-002-main-session-adopts-agent-runtime.md)
的 **D4（压缩归属暂留宿主）**；ADR-002 的 D1/D2/D3/D5 结论不变。

生效范围：
`crates/ava-harness/src/hooks/mod.rs`（`compose_transform_context`）、
`crates/ava-harness/src/agent_runtime/mod.rs`（`mount_compaction_context`）、
`crates/ava-server/src/session_run/mod.rs`（装配处不再手挂压缩）、
`crates/ava-server/src/session_run/hooks.rs`（`compose_transform` 去参）、
`crates/ava-server/src/session_run/driver.rs`（`facade_runtime` / `legacy_config`）、
`crates/ava-server/src/assembly/runtime_ports.rs`（`static_compaction_factory`）。

## 背景

- ADR-002 D4 的依据是：门面 `with_compaction` 在每次 run 的步骤 3.5 把
  `config.hooks.transform_context` **整体置为** `strategy.hook()`。而 server 装配处该字段已组合了
  「压缩变换（内）+ 钩子 contexts 注入（外）」（`session_run/mod.rs` 的 `wiring.compose_transform(...)`，
  负责 drain pending 落盘 `append_user_meta` 与 injected 重放）。注入工厂即让注入钩子失效，故当时压缩留宿主。
- 该折中的代价已在 ADR-002「后果」中登记：压缩归属双处；门面 `context_usage` / `compact_context`
  命令在主会话不生效；ADR-002 D4 明写触发条件「门面提供 `transform_context` 组合能力后收敛」。
- 收敛所需的最小能力只有一件事：门面在挂策略时**与已有钩子组合**，而不是覆盖。这不改变
  `with_compaction` 的对外契约（仍是「给这个 runtime 配一份压缩策略」），只修正它与宿主钩子的关系。

## 决策

### D1 门面组合、不覆盖宿主 `transform_context`

`hooks::compose_transform_context(inner, outer)` 为公开组合器（先 `inner` 后 `outer`）；
门面挂载改由私有 `mount_compaction_context(&mut LoopConfig, policy)` 完成：宿主已挂则
`compose_transform_context(policy, host)`，未挂则直接用 `policy`。`run` 与 `drive` 两条入口共用该函数。
**任何宿主的 `transform_context` 组合不得因门面挂压缩而丢失。**

### D2 挂载点按驱动分层，同一路径只挂一次

- runtime（缺省）：`driver::facade_runtime(handle)` 在 `handle.compaction` 为 `Some` 时
  `.with_compaction(static_compaction_factory(..))`，由门面挂载；
- legacy：`driver::legacy_config(handle, config)` 克隆 `LoopConfig` 并把 `strategy.hook()` 组合到宿主钩子内层，直调内核；
- 宿主装配处（`session_run/mod.rs`）**不再**挂压缩，`config.hooks.transform_context` 只含注入。

两条路径互斥（同一 run 只走一个驱动），压缩不会同请求跑两次。

### D3 策略实例单份，工厂只转发不新建

`static_compaction_factory` 返回宿主 `SessionRunHandle.compaction` 持有的同一 `Arc<CompactionStrategy>`；
不新建策略、不复制缓存。宿主的 `context_usage` / 手工 `compact_context` / `prompt_too_long` 自愈
与门面消费同一实例、同一份记账状态。

### D4 组合能力属 harness 公共契约

组合器公开（`ava_harness::hooks::compose_transform_context`），供任何宿主在需要同时挂多段
`transform_context` 时复用；后续若门面新增其它会写 `config.hooks.*` 的能力，须按 D1 的「组合优先」
语义实现，不得回退到覆盖。

## 备选方案与否决理由

| 方案 | 否决理由 |
| --- | --- |
| A 维持 ADR-002 D4（压缩留宿主、门面不接工厂） | 压缩归属长期双处：门面 `context_usage`/`compact_context` 在主会话失效，压缩记账与策略入口分叉；ADR-002 已把它登记为待收敛项，拖延只会扩大双份维护面 |
| B 保留门面覆盖语义，直接接工厂（S5 前的事实行为） | 覆盖会丢掉 server 的 hook 上下文注入（drain pending 落盘 + injected 重放），即语义倒退——这正是 ADR-002 D4 的成立理由 |
| C 由宿主在构造时把整套 `hooks` 传给门面并禁止门面写 `transform_context` | 门面 `with_compaction` 的覆盖行为仍留在契约里，其它宿主照旧踩坑；删改门面 compaction 端口的改动面大于补一个组合器 |
| D 只给门面提供「只读 context_usage 视图」，压缩仍留宿主 | 需要把宿主策略指针再穿过一个端口暴露给门面，等于 D3 的转发工厂再包一层，端口更多而收益不变 |

## 后果

- 正面：压缩归属单一来源，按驱动分层（runtime=门面 / legacy=driver）；门面 `context_usage` 与
  `compact_context` 在主会话（缺省 runtime）生效；宿主装配代码少一处钩子拼装；组合器成为可复用契约。
- 负面：`transform_context` 多一层组合闭包（每请求一次异步串联，成本可忽略）；legacy 分支需克隆
  `LoopConfig`（run 级一次）；`AVA_SESSION_DRIVER=legacy` 与 runtime 两条路径的压缩挂载逻辑需同步维护，
  直至 legacy 删除。
- 待办：① legacy 删除（ADR-002 D3 排期）时一并删除 `legacy_config` 与 `compose_transform_context` 的
  legacy 用法；② 无其它待办——ADR-002 列出的「压缩归属」项由此关闭。
- 触发重新审视：门面新增会写 `config.hooks.*` 的能力而未按 D1 组合；或出现「同一 run 压缩跑两遍」的
  证据（说明 D2 的驱动互斥被破坏）。

## 验证方式

| 项 | 命令 | 判据 |
| --- | --- | --- |
| 组合语义 | `cargo test -p ava-harness --lib -- compose_transform_context mount_compaction_context` | 2 passed：内层先/外层后；宿主钩子不被覆盖（顺序 `compacted` → `host-injected`） |
| harness 全量 | `cargo test -p ava-harness` | 全绿（含 `agent_runtime` 契约与集成用例） |
| 门面路径回归 | `$env:AVA_SESSION_DRIVER="runtime"; cargo test -p ava-server --lib` | 与 legacy 同基线（1531 passed） |
| 回退路径回归 | `$env:AVA_SESSION_DRIVER="legacy"; cargo test -p ava-server --lib` | 同上 |
| 静态检查 | `cargo clippy -p ava-harness --all-targets` / `cargo clippy -p ava-server --all-targets` | 无新增告警（server 仅改动前既有的 `redundant clone`） |
| 真实链路 | `.\dev.ps1`（缺省 runtime）+ 浏览器 `http://localhost:1234/` + local 供应商 | 普通问答流式完成；工具调用正常；长历史进入压缩后仍能继续回答 |
| 注入未失效 | 同上，发一条会话内「上下文注入」触发路径（`/context` 类命令）后继续提问 | 注入内容以 user 消息进入请求（drain pending 落盘 + 重放仍生效） |
