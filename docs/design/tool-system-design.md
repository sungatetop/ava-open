---
title: 工具系统设计
description: 梳理 ava 平台工具系统的设计：以 deepseek-harness（dsh）的 ToolDefinition 与守卫执行管线为参考模型，阐述 ava 的 AgentTool 端口、注册表、按需装配（tool_search）、preflight/审批/执行管线与结果契约，并给出对齐差距。
keywords: 工具系统, ToolDefinition, AgentTool, ToolRegistry, tool_search, deferred, preflight, 审批, MCP, ToolPresentation
author: AI 助手
date: 2026-10-13
updated: 2026-12-19
status: done
category: design
---

# 工具系统设计

本文是 ava 平台工具系统的专题设计文档，参考 [dsh 的工具子系统文档](file:///c:/workspace/SuperAI4/deepseek-harness/docs/subsystems/tools.md)（`tools.md` / `tool-execution-pipeline.md`）逐一梳理。先给参考模型，再给 ava 的实现映射（[ava-harness/src/tools](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools) / [ava-toolkit](file:///c:/workspace/SuperAI4/ava/crates/ava-toolkit) / [ava-harness/src/tool.rs](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tool.rs)），最后列对齐差距。

> **2026-12-19 修订**：按实际代码核对，更正三处失效内容（`ava-tools`/`ava-mcp` crate 已不存在、`metadata.loaded` 机制已废弃、并行调度不按 risk 分区），补齐截断批失败、并行三阶段时序、审批端口/策略分离与呈现声明制。核对明细见 [工具系统代码核对报告](file:///c:/workspace/SuperAI4/ava/docs/report/tool-system-code-verification-20261219.md)。

## 1. 参考模型：dsh 的工具系统

### 1.1 ToolDefinition：注册表持有的唯一契约

一个注册工具 = 模型可见 `ToolSchema`（name/description/parameters）+ 执行与呈现回调：

```ts
interface ToolDefinition extends ToolSchema {
  output: ToolOutputDefinition      // 必填：规范输出 schema + render/presentationMeta
  execute(args, exec): Promise<unknown>
  projectContent?(exec, result): ContentBlock[] | undefined   // post 前装填内容
  finalizeContent?(exec, result): ContentBlock[] | undefined  // 兜底末英里变换
  timeoutMs?: number                // 协作式超时（由 timeout 策略包实现，绝不下发模型）
  isConcurrencySafe?(args): boolean // 并行分组纯分类器（仅显式 true 才可并行）
  presentCall?(args): ToolCallView | undefined    // pending 态 UI（纯函数，可 replay）
  presentResult?(args, result): ToolResultView | undefined // completed 态 UI
}
```

关键裁定：

- **schemas() 白名单投影**：构建模型请求时只挑 name/description/parameters，`execute`/`output`/`timeoutMs` 等回调字段绝不进 wire。
- **defineTool DSL**：`ValueSchemaSpec` 统一参数与输出的类型化 schema（string/number/integer/boolean/null/array/object/json/oneOf），编译到强制子集的 raw JSON Schema；参数不匹配 → `ToolArgsError(INVALID_ARGS)`，输出违规 → `ToolOutputError(INVALID_TOOL_OUTPUT)`，都走正常工具错误路径。
- **结果二元组**：`ToolExecutionResult = Success { value, content, meta?, additionalContexts?, concludesTurn? } | Failure { error: ToolFailure{message, info?}, content }`。canonical `value` 是执行本地物，**只持久化 content/error/meta**——replay 还原呈现但不重建中间值。

### 1.2 执行管线：waterfall + 单调守卫

`ctx.tools.execute()` 的固定序列：

```
入参物化（解析一次、深冻结、非 JSON 拒绝、分配 token）
→ tools/pre-execute（可重排 waterfall：allow / deny(reason) / cancel / ask）
→ 注册的 ToolGuard（单调守卫：返回 reason 只能收紧、不能放行）
→ tools/execute（around 包装：仅此层可替换 signal）
→ 工具体（execute；deferContext / concludeTurn 可用）
→ projectContent（执行方在 post 前装填内容）
→ tools/post-execute（inspect/replace：accept(content|value) / block(feedback)）
→ finalizeContent（兜底内容变换，含管线失败路径）
→ tools/result（不可变权威结果，观察者只读）
```

- **PreToolDecision**：`allow | deny{reason, info?} | cancel | ask{reason?}`。`ask` 只有审批服务返回 allowed-once 才继续，否则降级 deny。**参数不可改写**——历史、审计、UI 与执行必须一致。
- **PostToolDecision**：`accept`（可替换 content 或 value，二者不可同时）或 `block`（把纠正反馈变成 isError 结果）。内容替换是呈现策略，不是保密策略。
- **调度**：loop 向注册表查询每个 pending 调用的 `ToolExecutionMode`——`parallel` 可与兄弟重叠、`exclusive` 独占并形成排序屏障。
- **复合工具**：`exec.deferContext(msg)` 把上下文（嵌套分发指令等）挂到**本执行自己的结果**上，loop 在 `tool/result` 落定后才追加，不打断外层调用。
- **未知工具 / 抛错工具** 都变成结构化错误（`UNKNOWN_TOOL` 等），调用失败但不终结 turn。

### 1.3 作用域与继承过滤

`ToolRestriction { allow?, deny? }` 是每个 scope 对**继承工具**的活过滤器：多个 restriction 求交集后，再叠加本 scope 自有注册（自有工具豁免过滤，子 agent 保留它负责应答的工具）。deny-only 放行后来新增的未列名继承工具，allow-list 则排除它们。

## 2. ava 的设计映射

### 2.1 分层与端口

| 层 | 位置 | 职责 |
|---|---|---|
| 工具端口（loop 面） | [ava-harness/src/tool.rs](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tool.rs) | `AgentTool` trait、`AgentToolResult`、`ToolPresentation`：loop 唯一依赖的工具契约 |
| 工具元模型 | [ava-harness/src/tools/](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools) | `ToolMetadata`、`RiskClass`、`ToolRegistry`/`FilteredRegistry`、权限端口（`PermissionEngine`/`Approver`/`Decision`）、`RuleEngine` |
| 内置工具集 | [ava-toolkit](file:///c:/workspace/SuperAI4/ava/crates/ava-toolkit) | 内置工具实现 + 聚合注册表（`registry.rs`：`is_direct`/`search_infos`/场景启用集） |
| 接入工具 | [ava-harness/src/mcp/](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/mcp) | MCP server 工具桥接（原 `ava-mcp` crate 已并入 harness） |
| 执行编排 | [ava-harness/src/tools_exec.rs](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools_exec.rs) | 工具批次执行（preflight + 整批并行/顺序 + terminate 规则 + 截断批失败） |
| 装配与按需下发 | [ava-server/src/assembly/](file:///c:/workspace/SuperAI4/ava/crates/ava-server/src/assembly) | `registry.rs`（工具装配）、`tool_search.rs`（`ToolSearchMode` + `DiscoveredTools`） |
| 审批策略实现 | [ava-server/src/sessions/mode/](file:///c:/workspace/SuperAI4/ava/crates/ava-server/src/sessions/mode) + [bridges/approval.rs](file:///c:/workspace/SuperAI4/ava/crates/ava-server/src/bridges/approval.rs) | `SessionPermissionEngine`（档位/规则/Plan 门禁）+ 审批桥（常驻授权/AI 审核/取消竞速） |

> `ava-tools` 与 `ava-mcp` 两个 crate 已不存在：工具元模型收敛进 `ava-harness/src/tools/`（`mod.rs` 注明「收敛自 ava-tools」），MCP 桥接收敛进 `ava-harness/src/mcp/`。**契约与端口类型在内核，策略实现留在 server**（CLI 有独立的轻量规则引擎，见 §2.3）。

`AgentTool`（端口，dyn 兼容、显式 `BoxFuture`）：

```rust
trait AgentTool: Send + Sync {
    fn definition(&self) -> ToolDefinition;          // 下发 LLM 的 schema
    fn label(&self) -> String;                        // UI 显示名
    fn prompt_snippet(&self) -> Option<String>;       // system prompt「Available tools」行
    fn prompt_guidelines(&self) -> Vec<String>;       // system prompt「Guidelines」bullets
    fn metadata(&self) -> ToolMetadata;               // 审批/权限评估元数据
    fn prepare_arguments(&self, args: Value) -> Value; // preflight 参数归一化 shim
    fn execution_mode(&self) -> Option<ToolExecutionMode>; // 覆写全局并行策略
    fn execute(&self, call, cancel, update) -> BoxFuture<Result<AgentToolResult, ToolFailure>>;
}
```

结果契约 `AgentToolResult { content, details, terminate, added_tool_names }`：

- `content` 给模型（文本与图片块混排），`details` 给 UI/日志——对应 dsh 的「canonical value 执行本地 + content 持久化」拆分；
- `terminate` 对应 dsh 的 `concludesTurn`，但语义更强：**仅整批结果全部 terminate 才提前结束 run**；
- `added_tool_names` 是 ava 特有的**工具自引入**通道：工具结果可声明新工具自该 transcript 点起可用，runner 经宿主 `ResolveAddedTools` 解析后追加进 context.tools。

### 2.2 注册与按需装配（deferred loading）

ava 采用「**注册表 + 按需装配**」架构（详见 [工具系统工作机制报告](file:///c:/workspace/SuperAI4/ava/docs/design/tool-system-report.md) 与 [deferred-tool-loading 重对齐设计](file:///c:/workspace/SuperAI4/ava/docs/ava-server/solutions/deferred-tool-loading-realignment-design.md)）：

- **注册是全局静态的**：所有工具（内置 + 业务 + MCP）进 `ToolRegistry`；
- **下发是按轮次动态的**：每轮直出集合 = 全局核心名单 ∪ 注册表实例的场景启用集 ∪ 会话发现集，MCP/插件来源恒直出；
- **直出判据是 `ToolRegistry::is_direct`**（不是元数据标志）：全局核心名单（`core_tools::is_core_tool`）+ `ava-toolkit::Registry` 的场景启用集（`with_scenario_tools`，「场景即名单」）；
- **发现集 `DiscoveredTools`**：会话级共享集合，装配时由历史 tool_result 的 `added_tool_names` 并集播种（保证 resume 后已发现工具仍可见），运行期经 `resolve_added_tools` 钩子同步；
- **元工具**：`ToolSearch`（按 name/category 检索，`search_text` 与模型可见 description 解耦）+ `ExecuteDeferredTool`（按名执行未下发工具）+ `ToolSuggest`，均在核心名单常驻；
- **开关 `ToolSearchMode`**：`Always`（默认，始终走搜索）/ `Auto { percent }`（上下文占用超阈值才降级）/ `Off`（逃生舱，全量直出）；
- 未下发工具不出现在 function-calling 选项中，但始终在注册表中可被 `ToolSearch` 发现、可被 `ExecuteDeferredTool` 执行；执行时的元数据以**内层真实工具**为准（审批桥解包 `tool_name`）。

### 2.3 执行管线（tools_exec）

每步的工具批次执行序列（[tools_exec.rs](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/tools_exec.rs)）：

```
模型输出 tool calls
→ 截断批检查（fail_truncated_calls）：stop_reason = length → 整批不执行，
   逐条以「参数可能被截断，请重新发起」错误结果落定（仍回调 tool_post）
→ 调度判定（整批二选一，不按调用分区）：
   tool_execution == Sequential  或  任一工具 execution_mode() == Some(Sequential) → 整批顺序
   否则 → 整批并行
→ 并行路径三阶段：
   Phase 1  按模型序为全部调用先发 ToolExecutionStart
   Phase 2  preflight（逐调用）：查找工具（未知 → isError 就地落定）
              · 取消检查（CancellationToken，审批返回后复查）
              · before_tool_call 钩子 / listener tool 瀑布（阻断 → 合成 isError ToolResult）
              · prepare_arguments 参数归一化
            → join_all 保序并发执行（ToolExecutionEnd 按完成序发射）
   Phase 3  按模型序落定 toolResult，listener tool_post 在每条消息公告前串行回调
→ execute(cancel, update)：协作式取消 + ToolPartial 进度流
   · 抛错 → loop 统一转 is_error = true 的 toolResult
→ 追加 toolResult 进上下文 → 解析 added_tool_names 引入新工具
```

- **取消**：`CancellationToken` 协作式传递，loop 不强制打断工具 future（实现方周期性检查并及时返回 `Err(ToolFailure)`）——对应 dsh「注册表无法硬杀同进程代码，靠 signal 协作」的同一取向。
- **审批（端口/策略分离）**：`Decision`/`PermissionEngine`/`Approver`/`PermissionRequest` 是**内核声明的端口**，内核 loop 自身不做任何权限判定；实际策略在 server（见 §2.1 表）。求值顺序：Plan 工作流硬门禁 → `deny_hit`（优先于含 Full 的所有档位）→ `allow_hit` → shell 只读特判 → 档位分发（Full/Auto/Custom/Manual）。审批桥另有四道实现级闸门：`ExecuteDeferredTool` 解包取内层真实元数据、CUA 只读动作强制降级免审批（ADR-018）、`pre_approved` 常驻授权静默放行、`session_trusted` 会话托管；AI 审核（ADR-019）只在「确定弹卡」后运行且仅写 `suggest` 不改判定。挂载点两处：主会话 `Listener::tool` 瀑布、子代理 `LoopHooks.before_tool_call`。双轴权限设计见 [permission-two-axis-redesign.md](file:///c:/workspace/SuperAI4/ava/docs/ava-server/solutions/permission-two-axis-redesign.md)。
- **超时**：ava 当前**无 per-tool 协作超时**（dsh 有 `timeoutMs` + 策略包装）。
- **呈现（声明制）**：`ToolPresentation` 六变体（`Todos`/`Deliverables`/`SubagentDone`/`TaskCreated`/`TaskEnd`/`SubagentUsage`）由工具在 `details` 中**声明**，宿主按声明派生领域事件、**不特判工具名**；失败/被拒结果无声明即不触发。

### 2.4 prompt 集成与 MCP / 技能

- `prompt_snippet` / `prompt_guidelines`：激活工具向 system prompt 注入一行简介与行为准则（dsh 的对应物在 system-prompt 子系统的工具分节）。
- MCP：[ava-harness/src/mcp/](file:///c:/workspace/SuperAI4/ava/crates/ava-harness/src/mcp) 把 MCP server 的 tools/list 结果桥接为注册表条目（全局 `<AVA_HOME>/mcp.json` + 工作区 `.ava/mcp.json` 覆盖，工作区受信任后加载）；MCP 来源工具**恒直出**、不参与 deferred 装配（2026-10-08 决策）。
- 技能（skills）：以文件形式挂载（`SKILL.md`），不占工具槽；与 dsh「skill 内容经 inject/user-message 进入」同路。

## 3. 对齐状态与差距

| # | 能力 | dsh | ava | 状态 |
|---|---|---|---|---|
| 1 | schema 白名单投影（回调不进 wire） | ✅ schemas() | ✅ `definition()` 只含 name/description/parameters | 已对齐 |
| 2 | 并行/独占调度 | ✅ parallel/exclusive + 屏障 | ✅ 全局 `ToolExecutionMode` + 工具 `execution_mode()` 覆写；任一工具声明 Sequential 即整批顺序 | 已对齐（无 per-call `isConcurrencySafe` 分类器，也无按 risk 的分区调度） |
| 3 | pre-decision（allow/deny/cancel/ask） | ✅ waterfall | ✅ `Listener::tool` 瀑布 / `before_tool_call` 钩子 + 审批桥（端口在内核、策略在 server，含常驻授权/会话托管/AI 审核/取消竞速） | 形态不同，语义等价 |
| 4 | 单调守卫（guard 只能收紧） | ✅ ToolGuard | ❌ 钩子可放行被前序收紧的调用 | **差距** |
| 5 | post-decision（accept/block/替换内容） | ✅ waterfall | ✅ after_tool_call 覆写 | 已对齐（无 block→纠正反馈形态） |
| 6 | 输出 schema 校验（output + render 分离） | ✅ 强制校验 | ❌ 工具体直接返回 content，无 canonical value 校验 | **差距** |
| 7 | per-tool 协作超时 | ✅ timeoutMs + 策略包 | ❌ | **差距** |
| 8 | deferContext（结果附加上下文） | ✅ | ✅ added_tool_names（仅工具引入通道，非通用上下文） | 部分对齐 |
| 9 | scope 继承过滤（ToolRestriction） | ✅ allow/deny 交集 | 部分：agent preset 工具面在 server 层装配，无 scope 链式过滤器 | **差距** |
| 10 | 按需装配（工具发现） | ✅ deferred tools + tool_search（经 PTC/SDK） | ✅ `ToolSearch` + `ExecuteDeferredTool` + 发现集（历史 `added_tool_names` 播种）+ `ToolSearchMode{Always/Auto/Off}` | 已对齐 |
| 11 | UI 呈现（presentCall/presentResult 纯函数） | ✅ | ✅ `ToolPresentation` 六变体声明制（宿主按声明派生事件，不特判工具名）；投影尚未纯函数化/可 replay | 已对齐（契约层），表现层待抽纯函数 |
| 12 | 错误结构化（ToolErrorInfo.name/code/reason） | ✅ | 部分：`ToolFailure{message}` 单层 | **差距** |

**结论**：ava 的工具系统在「端口化、白名单投影、按需装配、并行调度、审批门控」上与 dsh 已对齐；结构性差距集中在**决策管线的形态**——dsh 的三层 waterfall（pre/execute/post）+ 单调守卫 + 输出 schema 校验是「策略即事件」的组合式设计，ava 目前是「钩子 + 分区调度」的直接式设计。后续若引入子 agent 工具面隔离与插件生态，建议优先补齐 #4（单调守卫）与 #9（scope 继承过滤），它们是多 agent 场景下的正确性前提。
