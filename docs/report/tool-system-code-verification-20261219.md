---
title: 工具系统设计代码核对：文档与实现态偏差清单
description: 逐文件核对 ava 工具系统的真实实现（契约、注册表、按需装配、执行管线、审批、呈现），标出 tool-system-design.md 等文档中已过时的表述、缺失的实现，以及两处并行规则系统与 async_trait 用法等结构性问题。
keywords: 工具系统, AgentTool, ToolRegistry, ToolMetadata, ToolSearch, 审批, PermissionEngine, ToolPresentation, 文档偏差
author: AI 助手
date: 2026-12-19
status: review
category: report
---

# 工具系统设计代码核对：文档与实现态偏差清单

> 方法：以代码为唯一事实来源，逐项核对 [tool-system-design.md](../design/tool-system-design.md)（2026-10-13）。行号均为当前工作区实测。

## 1. 结论摘要

| # | 核对项 | 判定 |
| --- | --- | --- |
| 1 | `ava-tools` crate 承载工具元模型 | **过时**：crate 已不存在，类型收敛进 `ava-harness::tools` |
| 2 | `ava-mcp` crate 承载 MCP 桥接 | **过时**：crate 已不存在，实现在 `ava-harness/src/mcp/` |
| 3 | `metadata.loaded == true` 决定默认加载 | **错误**：`ToolMetadata` 无 `loaded` 字段，机制已改为 core 名单 + 场景集 + 发现集 |
| 4 | 并行/串行按 risk 分区调度 | **错误**：判据是全局 `ToolExecutionMode` 或任一工具声明 `Sequential` → 整批顺序 |
| 5 | `AgentTool` 端口签名（8 方法、`BoxFuture`） | **准确**（逐字段一致） |
| 6 | `AgentToolResult` 四字段 + terminate 整批判定 | **准确** |
| 7 | 审批「在 server 集成层落地」 | **方向对，粒度过粗**：端口在内核、策略在 server、挂载点有两处、护栏有 4 层 |
| 8 | preflight → 执行 → 落定管线 | **准确**，但缺三处实现（截断批失败、start/end 三阶段时序、`prepare_arguments` 位置） |
| 9 | 无 per-tool 超时 / 无输出 schema / 无单调守卫 | **仍然准确**（三项差距未变） |
| 10 | `ToolPresentation` 声明制呈现 | **文档未覆盖**（已实现 6 变体） |

## 2. 分层归属：文档 §2.1 已失效

文档第 70-76 行的分层表已不成立。实测 20 个 crate 中无 `ava-tools`、无 `ava-mcp`：

```
工具端口（loop 面）  ava-harness/src/tool.rs               AgentTool / AgentToolResult / ToolPresentation
工具元模型           ava-harness/src/tools/{tool,registry,permission,rules}.rs
                                                            RiskClass / ToolMetadata / ToolRegistry / FilteredRegistry
                                                            PermissionEngine / Decision / Approver / RuleEngine
执行编排             ava-harness/src/tools_exec.rs
MCP 桥接             ava-harness/src/mcp/
内置工具 + 聚合表    ava-toolkit/src/registry.rs + 各工具实现
装配与按需下发       ava-server/src/assembly/{registry,tools,tool_search}.rs
审批策略实现         ava-server/src/sessions/mode/engine.rs + bridges/approval.rs
```

`ava-harness/src/tools/mod.rs:1` 自述「工具抽象 + 注册表 + 权限放行类型（收敛自 ava-tools）」「权限作为工具放行的一部分归属本模块」。即**工具元模型与权限端口类型住在内核 crate**，但**策略实现不在内核**（见 §5）。

> 连带影响：`ava/docs/ava-tools/`（index/design/references/reports 等 35+ 处提到 ava-tools）整体描述的是已不存在的 crate；`docs/design/tool-system-design.md:75` 的 `ava-mcp` 链接亦为死链。

## 3. 工具契约（准确，仅补一处细节）

`AgentTool`（[tool.rs:105-152](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tool.rs)）8 个方法与文档完全一致，`execute` 返回 `BoxFuture<'_, Result<AgentToolResult, ToolFailure>>`（:146-151），无 `#[async_trait]`。

`AgentToolResult`（:43-52）四字段与文档一致；`terminate` 注释明确「仅当**整批**工具结果全部 terminate 才提前结束 run」，`should_terminate_batch`（[tools_exec.rs:428](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools_exec.rs)）落实该语义，与文档 §2.1 表述一致。

`ToolMetadata`（[tools/tool.rs:54-62](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools/tool.rs)）只有三个字段：`risk_level: String`、`requires_approval: bool`、`category: String`。**没有 `loaded`**。

## 4. 按需装配：文档 §2.2 整节过时

文档 §2.2（第 103-108 行）称「只有 `metadata.loaded == true` 的工具进入默认加载集合」——该字段不存在，机制已被 `deferred-tool-loading-realignment-design.md` 重写。实测（[assembly/tool_search.rs:27-86](file:///c:/workspace/SuperAI4/ava/crates/ava-server/src/assembly/tool_search.rs)）：

- **开关** `ToolSearchMode`：`Always`（默认）/ `Auto { percent }`（P2 已落地，对齐 claude-code tst-auto）/ `Off`（逃生舱，全量直出）。
- **直出判据** `ToolRegistry::is_direct`（[tools/registry.rs:41-52](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools/registry.rs)）= 全局核心名单 ∪ 注册表实例的场景启用集（`ava-toolkit::Registry::with_scenario_tools`，「场景即名单」）。
- **发现集** `DiscoveredTools`（会话级 `Mutex<BTreeSet>`）：装配时由历史 tool_result 的 `added_tool_names` 并集播种（resume 稳定），运行期由 `resolve_added_tools` 钩子同步。
- **恒直出豁免**：MCP / 插件来源（`ToolSource::Mcp` / `Plugin`，2026-10-08 决策）。
- **元工具**：`ToolSearch` + `ExecuteDeferredTool` + `ToolSuggest`（均在核心名单，[core_tools.rs:62-64](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools/core_tools.rs)）。

另外 `ToolSearchInfo` 携带 `search_text`（名称 + 描述 + category 拼接），与模型可见 description 解耦——文档未提及。

## 5. 审批：端口在内核、策略在 server、挂载点有两处

文档 §2.3 第 129 行称「审批在 server 集成层落到交互审批 UI」，方向正确但不足以描述实现。实测分三段：

**① 端口声明在内核**（[tools/permission.rs:10-78](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools/permission.rs)）：`Decision{allowed, needs_user, reason}`、`PermissionEngine::evaluate`、`Approver`、`ApprovalOutcome`、`PermissionRequest`（含 `tool_call_id` 回填键、`subject` 应用级主体、`suggest` 预选建议）。内核 loop 自身**不调用**任何权限逻辑。

**② 策略实现一：服务端会话感知引擎**（[sessions/mode/engine.rs:150-196](file:///c:/workspace/SuperAI4/ava/crates/ava-server/src/sessions/mode/engine.rs)），求值顺序固定五步：

```
1. Plan 工作流硬门禁（只读白名单 + 仅本会话计划文件可写 + shell 只读命令校验，失败关闭）
2. rules.deny_hit        → allowed:false, needs_user:false（deny 优先且高于 Full 档）
3. rules.allow_hit       → allowed:true（会话授权/常驻落盘条目）
4. shell 只读命令特判     → 各档位直接放行
5. 档位分发：Full 全放 / Auto 仅拦 Exec|External / Custom 按 risk_level 覆盖回退 manual / Manual 非只读需审批
```

`RiskClass::Read` 免审批、`Exec|External` 为 Critical，与文档「风险分级驱动审批」一致。

**③ 策略实现二：审批桥**（[bridges/approval.rs:291-460](file:///c:/workspace/SuperAI4/ava/crates/ava-server/src/bridges/approval.rs)），在 `evaluate` 之外还有四道实现级闸门，文档完全未载：

| 闸门 | 行为 |
| --- | --- |
| `effective_metadata` 二次修正 | `ExecuteDeferredTool` 解包内层 `tool_name` 取真实元数据；CUA 只读动作（screenshot/wait/cursor_position）强制降为 low + 免审批（ADR-018 D3） |
| `approver.pre_approved` | 常驻授权前置静默放行，不下发审批卡（Auto 档或非 CUA 调用） |
| `session_trusted` | 会话级托管（ADR-018 D5/D6），仅内存，新会话重问 |
| `AutoReview` | AI 审核（ADR-019）：仅在「确定弹卡」之后运行，Auto 档 + Exec/External 才触发；结论不改变判定，只写 `suggest` 与理由（Approve/Deny/Escalate） |

取消语义：审批等待与 `CancellationToken` 竞速，取消分支调 `approver.cancel(&call.id)` 后返回 `None`，由 harness preflight 复查取消并以 abort 结果落定（不在桥内伪造 denial）——与文档「取消协作式」一致但更具体。

**挂载点有两处**（文档未区分）：主会话走 `Listener::tool` 瀑布（[session_run/listeners.rs:117-176](file:///c:/workspace/SuperAI4/ava/crates/ava-server/src/session_run/listeners.rs)），子代理走 `LoopHooks.before_tool_call` 闭包（[subagent/host.rs:430](file:///c:/workspace/SuperAI4/ava/crates/ava-server/src/subagent/host.rs)），二者共用 `approval.handle()`。

## 6. 执行管线：主干准确，缺三处实现

文档 §2.3 的 ASCII 管线（第 114-126 行）与 [tools_exec.rs](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools_exec.rs) 主干吻合，但：

1. **调度判据不同**（:72-77）：`config.tool_execution == Sequential || 任一工具 execution_mode() == Some(Sequential)` → 整批顺序；否则整批并行。**不存在**「low risk 并行、write 串行」的按调用分区。`ToolExecutionMode` 仅 `Parallel`（默认）/ `Sequential`（[config.rs:16-22](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/config.rs)）。
2. **并行路径是三阶段时序**（:181-214），文档只写了「并发执行」：Phase 1 按模型序全部先发 `ToolExecutionStart` → preflight 逐调用就地落定（未找到/被阻断/已取消立即发 `ToolExecutionEnd`）→ Phase 2 `join_all` 保序并发、`ToolExecutionEnd` 按完成序 → Phase 3 toolResult 按模型序落定，listener `tool_post` 在每条消息公告前串行回调。
3. **`fail_truncated_calls`（:92-124）文档未载**：`stop_reason = length` 时整批调用不执行，逐条以「参数可能被截断，请重新发起」错误结果落定，仍回调 `tool_post`。

`prepare_arguments` 在 preflight 内调用（:231-283 `prepare_tool_call` → 无 listener 时零开销直连 `preflight_terminal`），与文档一致。

## 7. 呈现机制（文档未覆盖，实现已成熟）

[ToolPresentation（tool.rs:21-38）](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tool.rs) 6 个变体：`Todos` / `Deliverables` / `SubagentDone` / `TaskCreated` / `TaskEnd` / `SubagentUsage`。

- 由工具在结果里**声明**（`with_presentation` 写入 `details["presentation"]`），宿主按声明派生领域事件，**不特判工具名**（注释明示对齐 dsh `tool/result.meta` opaque 透传）。
- 失败/被拒结果无声明即不触发事件。
- 这是与 dsh `presentCall/presentResult` 同层的能力，文档 §3 对齐表未列此项。

## 8. 核对中发现的两个结构性问题（非文档问题）

**8.1 两套并行的规则系统，同名不同义**

| | `ava_harness::tools`（[rules.rs](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools/rules.rs)） | `ava_server::sessions`（[sessions/rules.rs](file:///c:/workspace/SuperAI4/ava/crates/ava-server/src/sessions/rules.rs)） |
| --- | --- | --- |
| 类型 | `RuleEngine` / `PermissionRule` / `RuleMatch` / `RuleBehavior{Allow,Ask,Deny}` | `PermissionRuleStore` / `SessionRuleSet` / `Rule` / `Pattern` / `RuleBehavior{Allow,Deny}` |
| 消费方 | 仅 `ava-cli`（审批 TUI，[main.rs:101,560](file:///c:/workspace/SuperAI4/ava/crates/ava-cli/src/main.rs)） | 服务端会话（`deny_hit`/`allow_hit`，含落盘常驻授权） |
| 能力 | 有 `Ask`（问一次） | 有 pattern 匹配 + 持久化 store，无 `Ask` |

同名 `RuleBehavior` 两处定义、语义集合不同，且 harness 侧那份在服务端主路径上完全未被使用——属内核层的「孤儿类型」，与 §5.4「harness 是运行时唯一权威」的意图相悖（两套规则各自演化）。

**8.2 `ToolRegistry` 使用 `#[async_trait]`**

[tools/registry.rs:27](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools/registry.rs) 的 trait 标注 `#[async_trait]`，而同一 crate 的 `AgentTool` 坚持 `BoxFuture`。项目规范 §5.2 明确「避免 `#[async_trait]`」，`deny.toml` 的 bans 也禁 async-trait（第三方 wrapper 放行）——此处为自研 crate 直接使用，属规范偏离，且让两个相邻端口的异步风格不一致。

## 9. 需修正的文档（按优先级）

| 文件 | 位置 | 问题 | 建议 |
| --- | --- | --- | --- |
| [tool-system-design.md](../design/tool-system-design.md) | :73、:75、:101 | 指向不存在的 `ava-tools` / `ava-mcp` crate 与报告 | 改为 `ava-harness/src/tools/`、`ava-harness/src/mcp/` |
| 同上 | :104-108（§2.2 全节） | `metadata.loaded` 机制已废弃 | 按 §4 重写为「core 名单 + 场景集 + 发现集 + ToolSearchMode」 |
| 同上 | :120-121 | 按 risk 分区并行/串行 | 改为「整批 parallel/sequential，任一工具声明 Sequential 即整批顺序」 |
| 同上 | :129 | 审批只有一句「server 集成层」 | 补端口/策略分离、四闸门、两挂载点 |
| 同上 | :110-126 | 缺 `fail_truncated_calls`、三阶段时序 | 补入管线图 |
| 同上 | §3 对齐表 | 缺呈现声明（`ToolPresentation`）一行 | 新增「结果呈现声明制：✅ 6 变体」 |
| [deferred-tool-loading 设计](../../ava-server/solutions/deferred-tool-loading-realignment-design.md) | `assembly/tool_search.rs:4` 注释 | 注释指向 `docs/ava-server/design/` | 改为 `docs/ava-server/solutions/` |
| 同上 | 文档内 `permission-two-axis-redesign.md` 链接 | 已迁到 `ava-server/solutions/` | 修链接 |
| `ava/docs/ava-tools/` 全目录 | 35+ 处 | 描述已删除的 crate | 归档或改指 `ava-harness/tools` 相关文档 |

## 10. 与前份三方对比报告的关系

[ava-dsh-openworker-harness-layering-comparison-20261219.md](file:///c:/workspace/SuperAI4/ava/docs/report/ava-dsh-openworker-harness-layering-comparison-20261219.md) 的对比结论（缺单调守卫、缺输出 schema 校验、缺 per-tool 超时）经本次代码核对**全部成立**。其中「工具元模型与审批引擎坐落在内核」一句需精确为：**契约与端口类型在内核，策略实现分布在 server 与 CLI，且存在两套互不复用的规则系统**（见 §8.1）。
