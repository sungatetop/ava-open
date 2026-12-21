---
title: ADR-004：删除 legacy 会话驱动与 AVA_SESSION_DRIVER，主会话只保留 harness 门面路径
description: 决定提前删除 ava-server 主会话的 legacy 直调分支、SessionDriver 枚举与 AVA_SESSION_DRIVER 环境变量，使三类执行入口只剩门面 AgentRuntime 一条装配路径；取代 ADR-002 的 D1「legacy 保留一个发布版本」。
keywords: ADR, legacy 驱动下线, AVA_SESSION_DRIVER, SessionDriver, AgentRuntime, session_run, 双路径收敛
author: AI 助手
date: 2026-12-21
status: accepted
category: decisions
supersedes: adr-002-main-session-adopts-agent-runtime.md
---

# ADR-004：删除 legacy 会话驱动，主会话只保留门面路径

## 状态

已采纳（accepted）。取代 [ADR-002](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-002-main-session-adopts-agent-runtime.md)
的 **D1「legacy 只作显式回退、保留一个发布版本」**；ADR-002 的 D2/D3/D5 与已被
[ADR-003](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-003-compaction-ownership-moves-under-driver.md)
取代的 D4 结论不变。

生效范围：
`crates/ava-server/src/session_run/driver.rs`（删枚举、`legacy_config` 与 match 分支）、
`crates/ava-server/src/session_run/mod.rs`（删 `session_driver` 形参、两处 `from_env()` 与选择日志）、
`crates/ava-server/src/session_run/driver_tests.rs`（删除文件）、
`crates/ava-server/src/assembly/runtime_ports.rs` 与 `session_run/{hooks,e2e_tests}.rs`（注释措辞）。

## 背景

- [ADR-002](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-002-main-session-adopts-agent-runtime.md)
  D1 约定：门面路径转缺省，`AVA_SESSION_DRIVER=legacy` 保留**一个发布版本**作回退窗口，删除作为独立变更。
- 事实一：项目仍处开发阶段，**无对外存量用户**；`AVA_SESSION_DRIVER` 从未进入任何已发布版本的默认取值，
  没有依赖 `=legacy` 的安装实例，回退窗口保护的对象不存在。
- 事实二：S6（[ADR-003](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-003-compaction-ownership-moves-under-driver.md)）
  把压缩挂载点按驱动分层，双路径因此需要**各自维护一份压缩/上下文组合逻辑**：
  `driver::facade_runtime` 的 `with_compaction` 与 `driver::legacy_config` 的
  `compose_transform_context(policy, host)`。任何压缩/钩子组合语义的后续改动都必须在两条路径上同步证明等价。
- 事实三：ADR-002 的验收标准 3「server 内主会话对 `run_agent_loop*` 直调为 0」与标准 4「legacy 一个版本后删除」
  在双路径存在期间恒定不成立，是方案文档 §八 中唯一长期未收口的两条。
- 事实四：`SessionDriver::from_env()` 使执行路径依赖进程环境变量（隐藏的运行时开关），
  测试与线上行为可能因环境不同而异，此类不可见分支不属主链路应有形态。
- 灰度事实：`AVA_SESSION_DRIVER=runtime`（缺省）已在 S3/S4/S5/S6 期间完整跑通全量 lib 测试与
  浏览器交互回归（一次性 run / resident / 续跑 / 手动压缩 / 工具调用），未出现只有 legacy 可复现的行为差异。

## 决策

### D1 删除 legacy 直调分支，三类入口只剩门面装配

`driver::run_session_loop` / `run_resident_loop` / `run_continue_loop` **不再**接收 `driver` 形参，
函数体只保留原 `Runtime` 分支逻辑（门面 `AgentRuntime::run` / `drive` / `resume`）；
`SessionDriver` 枚举、`impl SessionDriver`（`from_env` / `from_value`）与 `legacy_config` 一并删除。

### D2 删除 AVA_SESSION_DRIVER 与选择日志

不再有任何环境变量影响主会话执行路径；`session_run/mod.rs` 构造 run 时不做驱动选择，
`tracing::debug!(driver = ...)` 选择日志删除。**主会话执行路径不得由进程环境变量决定。**

### D3 压缩挂载只保留门面一处

压缩由 `driver::facade_runtime(handle)` 的 `.with_compaction(static_compaction_factory(..))` 挂载，
策略实例仍是宿主 `SessionRunHandle.compaction` 那一份（[ADR-003](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-003-compaction-ownership-moves-under-driver.md) D3 不变）。
宿主 `transform_context` 只余 hook 上下文注入组合。

### D4 保留的范围：非主会话入口不动

`welcome/agent.rs` 与 `memory_pipeline.rs` 对 `run_agent_loop*` 的直调**不在本次范围**，
按既有 TODO 处理；本决策只收口「主会话」执行路径。

### D5 删除即契约

删除后若需要回退到宿主手工装配，**不得**以重新引入环境变量开关的方式实现，须新写 ADR 说明动机
（ADR-002 的 A 方案已在其中列明否决理由）。

## 备选方案与否决理由

| 方案 | 否决理由 |
| --- | --- |
| A 继续保留双路径，等正式发布后再删除 | 回退窗口的收益前提是「有存量用户可能受影响」，而当前无对外存量用户、`legacy` 从未成为任何发布版本缺省值；成本却是持续的：压缩/钩子组合需在 `facade_runtime` 与 `legacy_config` 两处同步维护并证明等价，ADR-002 验收标准 3/4 长期无法收口，线上行为还可能因环境变量产生不可见分叉 |
| B 保留 legacy 分支但删掉 `AVA_SESSION_DRIVER`（改为 dead code） | 无调用点的分支只会腐烂：既不能作为可验证的回退手段，又继续占用「装配归属」这一决策的表述空间，并触发 dead_code 抑制；等价于把 A 的成本留下、收益去掉 |
| C 一次性删除并同时收敛 `welcome/agent.rs` / `memory_pipeline.rs` 的直调 | 二者不属主会话路径，其直调带有各自的宿主上下文（欢迎流程、记忆流水线）差异，需独立评估；混入本变更会放大 diff 与回归面，违反「单次变更自洽」约束 |

## 后果

- 正面：主会话执行路径唯一，装配知识只有门面一处实现；压缩/钩子组合只有一处挂载点，
  不会再出现「两份逻辑需同步证明等价」的维护负担；ADR-002 验收标准 3（主会话 `run_agent_loop*` 直调为 0）
  与标准 4（legacy 在一个版本后删除）**收口**；行为不再受进程环境变量影响。
- 负面：失去「设置 `AVA_SESSION_DRIVER=legacy` 即回退」的应急手段，若门面路径在真实长会话暴露语义缺口，
  只能修复门面或回滚版本；`driver.rs` 的三类入口函数签名变更属内部 API 破坏（crate 内 `pub(crate)`，无对外影响）。
- 待办：`welcome/agent.rs` 与 `memory_pipeline.rs` 的 `run_agent_loop*` 直调仍按既有 TODO 处理（不属主会话收口范围）。
- 触发重新审视：门面 `AgentInput` / `AgentRuntime` 契约无法表达主会话新增定制，且无法在不破坏其它宿主的前提下扩展。

## 验证方式

| 项 | 命令 | 判据 |
| --- | --- | --- |
| 回归 | `cargo test -p ava-server --lib` | 1528 passed / 0 failed（基准 1531 − 3 个已删的 `SessionDriver::from_value` 单测） |
| 静态检查 | `cargo clippy -p ava-server --lib` | 无新增 warning（仅改动前既有 3 条：`bridges/approval.rs:383`、`sessions/messages.rs:267`、`sessions/mod.rs:716`） |
| 残留引用 | `rg -n "SessionDriver\|session_driver\|AVA_SESSION_DRIVER" crates/` | 仅历史文档/ADR 记录命中，代码内为 0 |
| 真实链路 | `.\dev.ps1` + 浏览器 `http://localhost:1234/`（local 供应商） | 一次性 run / resident 续轮 / 工具调用 / 手动压缩均正常（灰度期间已在缺省 runtime 下验证） |
