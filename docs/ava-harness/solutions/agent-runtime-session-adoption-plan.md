---
title: 主会话采纳 AgentRuntime 实施方案（门面契约扩展 + 端口适配 + 对拍灰度）
description: 在门面已存在但仅子代理使用的前提下，把 ava-server 主会话的三类执行入口（一次性 run / resident / continue）迁到 AgentRuntime 的详细实施方案，含契约扩展、端口适配、灰度对拍、分步工作量与回退方式。
keywords: AgentRuntime, 装配归属, 门面采纳, 端口适配, 对拍, 灰度, session_run, 实施方案
author: AI 助手
date: 2026-12-20
updated: 2026-12-21
status: review
category: solutions
---

# 主会话采纳 AgentRuntime 实施方案

> 前置：[ADR-001 纯编排内核](file:///c:/workspace/SuperAI4/ava/docs/ava-harness/decisions/adr-001-pure-orchestration-kernel.md)、[ADR-004 端口化 LLM/工具](file:///c:/workspace/SuperAI4/ava/docs/ava-harness/decisions/adr-004-port-based-llm-and-tools.md)、[Agent 门面演进方案](file:///c:/workspace/SuperAI4/ava/docs/ava-harness/solutions/agent-facade-evolution-plan.md)（门面已落地，本方案是其「采纳阶段」）。

## 一、目标与非目标

**目标**

- T1 主会话三类执行入口改由 `AgentRuntime` 执行：`session_run/mod.rs:1025`（一次 run）、`:1920`（resident）、`:404`/`:1097`（continue）。
- T2 装配产物从 server 命令式代码（`AssembledRun` 六字段）转为「门面契约 + server 端口实现」。
- T3 行为等价：`AgentEvent` 序列对拍为空 diff。

**非目标（明确不做）**

| 不做 | 原因 / 归属 |
| --- | --- |
| 把 resident 驱动并进 `drive()`（档 B） | 需重写 `RunExit`/`pending_force`/`keepInbox`/goal pull 语义，数千行、高风险；留待 SDK 阶段 |
| 模型目录迁出 `ava-providers`、`transcript` 外提 | 独立议题（见 [分层建议](file:///c:/workspace/SuperAI4/ava/docs/design/agent-runtime-layer-boundary-model-and-transcript.md)） |
| `welcome/agent.rs:79`、`memory_pipeline.rs:381` 同步切换 | 同批登记 TODO，不阻塞主链路；它们装配简单，风险与收益都低 |
| 新增 `AgentContext` 直传口（`input.context`） | 会让门面退化为「传上下文直跑」，放弃装配职责，与本方案目标相反 |

## 二、契约扩展（ava-harness，向后兼容）

全部为 `AgentInput` 新增可选字段（`Default` 有值），现有三处消费者零改动。

### C1 `opening: Vec<AgentMessage>`

- 语义：宿主预构造的首轮消息（meta 注入段 + 主输入 + 附件引用）。非空时**替代** `prompt` 分支；inbox 的 `claim_open` 仍优先（保持驱动语义）。
- 落点：`run` 步骤 5（`agent_runtime/mod.rs:506-520`）与 `drive` 步骤 5（`:712-726`）。
- 理由：`AssembledRun.prompts` 是 `Vec<AgentMessage>`（`session_run/mod.rs:209`），单 `prompt: String` 无法承载。

### C2 `tools: Option<Vec<Arc<dyn AgentTool>>>` + `AgentDeps.tools: Option<Arc<dyn ToolSource>>`

- 语义：`Some` 时跳过 `deps.tools.tools_for(...)`，且**不覆盖** `context.tools`（现状 `:437-442` + `:462` 无条件覆盖）。
- 二者二选一，都缺则返回明确错误（`AgentRunError::Tools`）。
- 理由：主链路工具面是按会话态构建的 registry（含 MCP 热更、interactive、技能工具），实现 `ToolSource` 会复制同一逻辑；直传最等价。动态追加仍走既有 `hooks.resolve_added_tools`。

### C3 `config_overrides: Option<ConfigOverrides>`

- 语义：门面构造 `LoopConfig` 后逐项 apply，仅允许覆盖「宿主确有定制需求」的字段。
- 前置：S0 需枚举 `LoopConfig` 全字段，产出对照表；已知可注入口为 `vision`/`max_tokens`/`max_tool_steps`/`hooks`（`:465-479`）。
- 理由：除此之外的字段一旦回落默认值即行为漂移（工具并发、停止条件、thinking 等）。

### 复用而不新增的部分

`cancel`、`sinks: Vec<EventSink>`、`hooks: LoopHooks`、`resolved: Option<ResolvedModel>`、`with_compaction`、`with_overflow_retries`、`context_usage()`、`compact_context()`、`auto_compact_enabled()/set_auto_compact()` 均已具备，直接使用。

## 三、端口适配（ava-server）

新增 `assembly/runtime_ports.rs`，四件事：

| 端口 | 实现 | 说明 |
| --- | --- | --- |
| `ProviderResolver` | 包 `assembly::provider::resolve`（`provider.rs:50`）+ 会话 model override + `ModelStore` 默认 | ~60 行；`ResolvedModel` 保持现状字段 |
| `CompactionFactory` | 复用现有 strategy 构造逻辑，把 server 的会话级缓存**删除**，改由门面缓存 | 净删；压缩 API 全部走门面的 `context_usage`/`compact_context` |
| `sinks` | `vec![Arc::new(move \|ev\| run_sink.emit(ev)) as EventSink]` | `RunSink` 已消费 `AgentEvent`，无结构变更 |
| `hooks` | 组装 `LoopHooks`（审批、reminder、goal、slot、`resolve_added_tools`、`convert_to_llm`）；若主链路已有 `hooks.inbox`，原样传入（门面仅在 `None` 时挂 `StatefulInbox`，`:475-479`） | 防 inbox 双份 |

**实例生命周期**：`SessionHandle` 持有 `Arc<AgentRuntime>`；每次 run **必须传 `history`**（从 transcript 水合），利用 `:456-459` 的覆盖语义保持「每 run 重新水合」，避免门面持有上下文与落盘 transcript 漂移。切换 definition（agent/mode/team）时**重建实例**（不新增 `set_definition`），靠 history 重灌恢复。

## 四、实施步骤

| 步 | 内容 | 改动 | 规模 | 完成判据 |
| --- | --- | --- | --- | --- |
| S0 | 调研基线：枚举 `LoopConfig` 字段 → overrides 对照表；确认 `config.hooks.inbox` 现状；列出 6 个调用点的前置/后置逻辑 | 只读 | 0 | 产出对照表附本文件 |
| S1 | harness 契约扩展 C1/C2/C3 + `AgentDeps.tools` 可选 | `agent_runtime/mod.rs`、`mod_tests.rs` | ~120 行 | `cargo test -p ava-harness`；新增 3 条单测（opening 优先、tools 直传不覆盖、overrides 生效） |
| S2 | server 端口适配层 `assembly/runtime_ports.rs` | 新增文件 | ~220 行 | 编译 + `cargo test -p ava-server` 现有测试全绿（未接主链路） |
| S3 | 单点切换：一次性 run（`:1025`）走 `SessionRuntime::run` | `session_run/mod.rs` 局部 + 新 `SessionRuntime` | ~180 行 | `AVA_SESSION_DRIVER=runtime` 下对拍全绿 |
| S4 | resident（`:1920`）与 continue（`:404`/`:1097`）切换，server resident 外壳保留 | `session_run/resident.rs`、`mod.rs` | ~200 行 | 对拍全绿 + 手动冒烟（取消/强推/resume） |
| S5 | 删除 server 手工 `AgentContext`/`LoopConfig` 组装与压缩双份缓存；`AVA_SESSION_DRIVER` 默认改 `runtime`，legacy 保留一版 | 多处 | 净删 ~320 行 | server 内主会话对 `run_agent_loop*` 直调为 **0** |

## 五、对拍设计（等价性的唯一硬判据）

- **采集**：新旧链路都前置同一个 `RecordingSink`，落 `AgentEvent` 序列 JSON。
- **归一化**：剔除时间戳/耗时/随机 id，保留 `type` + 关键字段（tool 名、增量文本、usage、stop reason）。
- **用例矩阵**：① 单轮纯文本 ② 多轮工具（含并行）③ 工具报错重试 ④ 审批 allow/deny/超时 ⑤ steer 中途注入 ⑥ followup ⑦ 取消 ⑧ 长历史触发压缩后继续 ⑨ resume（重启继续）⑩ 图片附件 + meta 注入段（专测 C1）⑪ 中途切模型。
- **判据**：diff 除白名单外为空。放 `ava-server/tests/`（对拍逻辑）+ `scripts/session-driver-diff.ps1`（local 供应商真实调用驱动）。

## 六、风险与回退

| 风险 | 防线 | 回退 |
| --- | --- | --- |
| 首轮注入段丢失 | C1 + 用例⑩ | 切 env 回 legacy |
| 工具面被覆盖丢失 | C2 + 用例②③ | 同上 |
| 消息重复/丢失（inbox 双份） | 传入既有 `hooks.inbox`；S0 先确认 | 同上 |
| 重复压缩 / 历史多丢一段 | 删除 server 侧 strategy 缓存，只留门面 | 同上 |
| resume 后回滚/重复 | 每 run 传 `history`；用例⑨ | 同上 |
| `LoopConfig` 字段默认化漂移 | S0 对照表 → C3 逐项补齐 | 同上 |

回退开关：`AVA_SESSION_DRIVER=legacy|runtime`，S5 前默认 `legacy`，全程不删 legacy 路径。

## 七、工作量汇总

harness 约 +120 行，server 约 +600 / −320 行，测试约 +280 行；分 5 个可独立合入的变更（S1–S5），每步均满足「单次变更 ≤800 行」并保持编译与测试全绿。

## 八、验收标准

1. 用例矩阵 11 项对拍全绿，`cargo test` 全量通过。
2. 真实 local 供应商冒烟：多轮工具 + 压缩 + resume 各一次。
3. 主会话内 `run_agent_loop*` 直调为 0；`welcome`/`memory_pipeline` 直调点登记为后续 TODO。
4. `AVA_SESSION_DRIVER` 默认 `runtime`，legacy 分支在一个版本后删除。

## 九、已定决策（2026-12-21）

| 编号 | 决策 | 取舍理由 |
| --- | --- | --- |
| D1 | **C2 取直传**：`AgentInput.tools = Some(..)` 直通会话 registry，server 不实现 `ToolSource`；`AgentDeps.tools` 改为可选 | 最等价、省一份重复逻辑；`ToolSource` 留给 SDK 外部使用方 |
| D2 | **definition 切换重建实例**，不新增 `set_definition` | 零 harness 改动；每 run 传 `history` 已保证状态可由 transcript 重灌 |
| D3 | **S5 保留 legacy 一个版本**再删 | 保留线上回退窗口，删除作为独立变更 |
| D4 | **S5 只切缺省值，压缩归属不收敛** | 门面 `with_compaction` 覆盖宿主 `transform_context` 组合会丢 hook 上下文注入；压缩工厂端口删除，留待门面支持组合后重做（详见 §10.7 与 [ADR-002](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-002-main-session-adopts-agent-runtime.md)） |

## 十、S0 调研结论

### 10.1 `LoopConfig` 全字段（`config.rs:29-71`）与主链路实际定制

C3 的 `ConfigOverrides` 覆盖**除 `hooks` 外全部 15 个字段**（逐项 `Option`），避免任何字段回落默认造成漂移：

| 字段 | 主链路现赋值点 | 是否纳入 overrides |
| --- | --- | --- |
| `model` | 装配期由 resolved 决定 | 是（保持一致） |
| `vision` | `assembly/mod.rs:449` | 是 |
| `max_tokens` | `assembly/mod.rs:467`、`session_run/mod.rs:1497` | 是 |
| `stream_usage` | `assembly/mod.rs:472` | 是 |
| `temperature` / `top_p` / `top_k` | `assembly/mod.rs:477-479`、`session_run/mod.rs:1494` | 是 |
| `tool_execution` | 未定制（用默认） | 是（纳入以便未来） |
| `max_tool_steps` | `welcome/agent.rs:74`、`memory_pipeline.rs:378` 等 | 是 |
| `thinking` / `reasoning_effort` / `reasoning_efforts` | `assembly/mod.rs:455,459,484` | 是 |
| `thinking_format` | `assembly/mod.rs:462` | 是 |
| `max_retries` | 未定制 | 是 |
| `listeners` | `session_run/mod.rs:1641`（**门面当前无注入口，必须补**） | 是 |
| `hooks` | 由 `AgentInput.hooks` 承载 | 否（走既有字段） |

### 10.2 inbox 现状（风险 R3 已排除）

`config.hooks.inbox` 在 server 侧已装配：`assembly/mod.rs:506` 挂队列 `Arc<dyn Inbox>`，`session_run/mod.rs:1766` resident 挂 `ResidentInbox`。门面仅在 `hooks.inbox` 为 `None` 时才挂 `StatefulInbox`（`agent_runtime/mod.rs:475-479`），因此**原样透传 `input.hooks` 即无双份消费**，无需 `without_inbox()`。

### 10.3 四处 run 的前置/后置逻辑（S3 补入）

一次性 run（`:1025` 所在 spawn）的边界可切分为三段，门面切换只替换中段：

| 段 | 内容 | 归属 |
| --- | --- | --- |
| 前置 | 用量/上下文快照、autotitle、reminder、goal pull、`assemble_run`（provider 解析、工具面、钩子、压缩策略） | 门面调用**之外**（`assemble_run` + spawn 前段） |
| 中段 | 主循环（`run_agent_loop`：`AgentStart` → `drive` → `AgentEnd`） | 本次替换为 `driver::run_session_loop` |
| 后置 | panic/错误终态合成、`prompt_too_long` 自愈、`memory_pipeline.on_run_finished`、强推/队列 pull-up、`RunCleanupGuard` | 门面调用**之外**（spawn 后段），S3 未改动 |

`continue`（`:404`/`:1097`）与 resident（`:1920`）的后置逻辑同理，但它们的「中段」在 S4 才切换。

### 10.4 S1 / S2 落地记录（2026-12-21）

**S1（已完成）**：`AgentInput` 增 `opening` / `tools` / `config_overrides`，`AgentDeps.tools` 改 `Option`；`ConfigOverrides` 覆盖除 `hooks` 外 15 字段。空 `prompt` 的 legacy 开轮语义**保留**（`opening` 仅在非空时替代 `prompt`），避免 `context_is_held_across_runs` / `command_interface_compacts_held_context` 等既有语义漂移。新增 3 条单测（opening 优先、tools 直传不触 ToolSource、overrides 生效）。

**S2（已完成，未接主链路）**：新增 `assembly/runtime_ports.rs`，实际落地四件桥接：

| 项 | 形态 | 说明 |
| --- | --- | --- |
| `resolved_model` | `&ResolvedProvider → ResolvedModel` | llm 流与视觉门控同源，不二次推断 |
| `RouterProviderResolver` | `impl ProviderResolver` | 复用 `provider::resolve` + `llm_stream`，持 `Arc<Mutex<ProviderRouter>>` + partition + 默认模型 |
| `facade_parts` | `LoopConfig → FacadeParts { hooks, overrides }` | **穷尽解构**，`LoopConfig` 加字段会编译失败（防静默回落默认值） |
| `static_compaction_factory` | `Arc<CompactionStrategy> → CompactionFactory` | 宿主预装配策略直接复用，S5 再删 server 侧缓存 |

与 §三 表格的差异：`sinks` 无需包装（`RunSink::sink()` 已产出 `EventSink`）；`hooks` 组装**不**在本模块完成——它与审批/压缩/reminder/goal/slot 的业务装配在 `session_run` 内，S3/S4 随调用点迁移，本模块只做「已定型 `LoopConfig` → 门面输入形态」的纯转换。`#![allow(dead_code)]` 已在 S3 接线时移除（仅 `static_compaction_factory` 保留 `#[allow(dead_code)]` 至 S5）。

### 10.5 S3 落地记录（2026-12-21）

**范围**：仅切换一次性 run（`session_run/mod.rs` 的 spawn 处），resident 与 continue 仍走 legacy（S4）。

**新增 `session_run/driver.rs`**：

| 项 | 形态 | 说明 |
| --- | --- | --- |
| `SessionDriver` | `Legacy` / `Runtime` 枚举 + `from_env()` / `from_value()` | 读 `AVA_SESSION_DRIVER`，`runtime` 才启用门面，缺省/空/未知一律回落 legacy（未知值告警） |
| `LoopRun<'a>` | 7 字段入参结构 | 聚合 `handle / prompts / context / config / cancel / resolved / sink`，规避 8 参函数 |
| `run_session_loop` | `driver + LoopRun → Result<RunOutput, String>` | 两条路径同构返回；legacy 分支 `Arc::clone(&resolved.llm)` 后直调 `run_agent_loop` |
| `run_via_facade` | 私有 | `facade_parts(config.clone())` → `AgentInput{opening, tools: Some(context.tools), history, system_prompt, hooks, config_overrides, cancel, sinks, resolved}`；`AgentRuntime::new(deps).without_inbox()` |

**装配产物的变化**：`AssembledRun` 增 `resolved: ResolvedModel` 字段，`assemble_run` 内由 `runtime_ports::resolved_model(&output.resolved)` 派生，并把 `llm` 改为 `Arc::clone(&resolved.llm)`——保证门面路径与 legacy 路径用**同一个**已解析产物，不二次 `llm_stream`。

**上下文回写（方案 A）**：门面 `run` 持有自己的 `held` 上下文，返回 `AgentOutput.messages`（本轮新增消息，含 opening）。宿主在门面成功后执行 `context.messages.extend(messages)`，因此既有的 `prompt_too_long` 自愈块（`take_pending_self_heal` → `compact_now` → `run_agent_loop_continue`）**无需改动**即继续工作；失败时 `context.messages` 不变，与 legacy 一致。

**灰度期刻意不做的三件事**：
1. **不注入压缩工厂**：宿主 `LoopHooks.transform_context` 已组合「压缩 hook + hook 上下文注入」，门面注入工厂会覆盖该组合。`static_compaction_factory` 留到 S5。
2. **不启用门面自愈**：`with_compaction` 未调用，门面 overflow 自愈分支天然不触发，自愈仍由宿主负责。
3. **不改 resident / continue**：S4 范围。

**验证**（2026-12-21 实测）：

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 编译 | `cargo check -p ava-server --lib` | 无 error / warning |
| driver 单测 | `cargo test -p ava-server --lib -- driver:: runtime_ports` | 13 passed（含 `driver_tests.rs` 3 条：缺省/精确/未知取值） |
| 全量回归 | `cargo test -p ava-server --no-fail-fast` | 全绿（lib 1530 passed；`builtin_proxy_stream_e2e` 曾因服务就绪 30s 超时单次失败，单独重跑与全量重跑均通过，属启动竞态非回归） |
| 对拍（legacy） | `AVA_SESSION_DRIVER=legacy cargo test -p ava-server --lib session_run::e2e_tests` | 19 passed（含新增 `one_shot_run_completes_and_persists_turn`） |
| 对拍（runtime） | `AVA_SESSION_DRIVER=runtime` 同上，并全量 `--lib` | 19 passed / lib 1531 passed；首跑经临时探针确认门面分支命中 1 次 |

**对拍载体的发现与补齐**：`session_run/e2e_tests.rs` 既有 18 条用例经 `with_facade_deps` 全部走**常驻 driver 投递**（路径 A，S4 范围），对 S3 一次性 run 分支零覆盖——`agent_team_smoke_local` 等真实 API 冒烟同理。故在 `e2e_tests.rs` 抽出 `build_rig_with(tag, spec, resident)`（`build_rig` 保持 `resident=true` 语义不变），新增 `one_shot_run_completes_and_persists_turn` 以 `resident=false` 落 per-run spawn 分支，断言两驱动共有的外部语义（`turn_start` 起始、终态 `completed`、主输入进模型请求且以 user item 落盘、`assistant_message` 进流），作为 `AVA_SESSION_DRIVER` 两取值的对拍基线。

### 10.6 S4 落地记录（2026-12-21）

**范围**：把 resident（`run_resident_once`）与 continue（一次性 run 的 `prompt_too_long` 自愈、`resident_self_heal`）也收敛到门面；server 的常驻外壳（claim → assemble → 终态合成 → 强推/队列）保持不变。

**harness 侧契约补齐（`agent_runtime/mod.rs`）**：

| 项 | 形态 | 说明 |
| --- | --- | --- |
| `AgentInput.resume` | `bool`（默认 `false`） | `true` 时不注入任何新输入（`opening` / `prompt` 均忽略），直接 `run_agent_loop_continue`——门面承接宿主续跑语义 |
| `AgentRuntime::drive` | `AgentInput → Result<AgentOutput, AgentRunError>` | 由「返回 `()`」改为返回聚合结果（`output/messages/reason/tool_count/用量`），宿主可取回本段新增消息 |
| `ResolvedModel: Clone` | derive | 宿主 `&ResolvedModel` 可直接复制进 `AgentInput.resolved`，不重建解析产物 |
| 空输入语义修正 | `opening` 与 `prompt` 皆空 = **无新输入** | 不再注入 `user_text("")`；`run` 提前收口时仍 `write_back_context`（宿主 history 不丢、压缩策略已构造可查用量） |

空输入语义修正的必要性：灰度对拍发现 `sessions::tests::retry_requires_retriable_error_tail_with_user_anchor` 在 runtime 下回归——`RunSource::Retry` 的 `prompts` 为空（retry 复用历史提问、不追加 user 消息），legacy `run_agent_loop([])` 不开轮但门面回落到 `user_text("")`，凭空多出一条空用户消息。修正后 driver 侧对空 `prompts` 显式用 `resume: true`（语义即「从末条用户锚点续跑」），两驱动行为一致。

**server 侧（`session_run/driver.rs` 新增三个入口 + 公共装配）**：

| 项 | 形态 | 说明 |
| --- | --- | --- |
| `run_resident_loop` | `driver + ResidentRun → RunOutput` | legacy 直调 `run_agent_loop_resident`；runtime 走 `AgentRuntime::drive`（`without_inbox` 透传宿主 `hooks.inbox`，常驻语义不依赖实例 inbox） |
| `run_continue_loop` | `driver + ContinueRun → RunOutput` | legacy 直调 `run_agent_loop_continue`；runtime 走 `resume: true` 门面 `run` |
| `run_facade` / `facade_deps` / `facade_input` | 私有 | 统一三类入口的「门面调用 + 消息回写」与入参装配；`facade_input` 已含 `facade_parts`、`tools: Some(context.tools)`、`history`、`system_prompt`、`resolved: Some(clone)` |
| `LoopRun/ResidentRun/ContinueRun.resolved` | `&'a ResolvedModel`（原为所有权） | 主循环消费 `resolved` 后自愈续跑仍需它，改引用避免 clone 整份产物；顺带删除 `AssembledRun.llm` 冗余字段（legacy 由 `resolved.llm` 克隆派生） |
| `resident_self_heal` | 增 `session_driver: SessionDriver` + `resolved: &ResolvedModel` | 体内部改调 `run_continue_loop` |

**测试适配**：`crates/ava-harness/tests/agent_runtime.rs`（5 处）与 `tests/smoke_local.rs`（1 处）的 `AgentInput` 字面量补 `resume: false`；`agent_runtime/mod_tests.rs` 的 `command_interface_compacts_held_context` 首跑改为带非空 prompt（新语义下空输入不开轮，用量不会被策略记账），`context_is_held_across_runs` 注释同步。

**验证**（2026-12-21 实测）：

| 项 | 命令 | 结果 |
| --- | --- | --- |
| harness 全量 | `cargo test -p ava-harness` | 全绿（lib 575 passed / 3 ignored，集成 17 套件全绿） |
| 回归（legacy） | `$env:AVA_SESSION_DRIVER="legacy"; cargo test -p ava-server --lib` | 1531 passed / 0 failed |
| 回归（runtime） | `$env:AVA_SESSION_DRIVER="runtime"; cargo test -p ava-server --lib` | 1531 passed / 0 failed（含前述 retry 用例） |
| 单点复核 | 同上 + `-- retry_requires_retriable_error_tail_with_user_anchor square_models` | 9 passed（`square_models` 首轮失败为 `TcpListener::bind` 竞态，非回归） |
| clippy | `cargo clippy -p ava-harness --all-targets` | 无 error / warning |
| clippy（server） | `cargo clippy -p ava-server --all-targets` | 仅改动前既有告警（`agent_team/*_tests.rs`、`sessions/tests.rs` 的 `redundant clone`、测试目标 `await_holding_lock`） |
| 交互回归（runtime） | `.\dev.ps1`（`AVA_SESSION_DRIVER=runtime`）+ 浏览器 `http://localhost:1234/`，local 供应商真实调用 | 登录 → 新建会话 → 流式中文回答（completed 11s）；再发「列出工作目录前 5 项」→ `ListDir` 工具卡 + 具体条目回答（7s），刷新后历史完整 |
| 交互回归（legacy） | 同上但 `-SkipBuild` 且清除 `AVA_SESSION_DRIVER`（缺省 legacy） | 新建会话 → `ListDir` 工具卡 + 中文总结（6s），终态 completed，无错误提示；边车日志仅 OTel 导出网络错误（环境噪声，与本次改动无关） |

**灰度默认为 legacy**：`AVA_SESSION_DRIVER` 缺省仍是 legacy，默认切 runtime 与删除 server 手工装配留给 S5。

### 10.7 S5 落地记录（2026-12-21）

**范围**：只做「缺省切 runtime + 清未接线端口」，**不**在同一变更里删 server 手工装配（[决策 D3](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-002-main-session-adopts-agent-runtime.md)）。

| 项 | 形态 | 说明 |
| --- | --- | --- |
| `SessionDriver` 缺省 | `Runtime`（`#[derive(Default)]` + `#[default]`） | `from_value`：`legacy` → `Legacy`；`runtime`/空/缺省 → `Runtime`；未知值告警后回落 `Runtime`（不再回落 legacy） |
| legacy 分支 | 保留不动 | 仅 `AVA_SESSION_DRIVER=legacy` 可达；删除作为独立变更（回退窗口一个版本） |
| `static_compaction_factory` | **删除** | 与 §10.4「S5 接入」的预期相反：门面 `with_compaction` 会用 `strategy.hook()` **整体覆盖** `config.hooks.transform_context`，而宿主该钩子已组合「压缩变换 + hook 上下文注入」，接入即造成 hook 上下文注入失效（语义倒退）。压缩归属暂留宿主，端口留待门面支持 `transform_context` 组合后重做 |
| `#[allow(dead_code)]` | 清除 | 随该函数一并删除；`runtime_ports.rs` 现无 dead_code 抑制 |
| 模块文档 | `driver.rs` / `runtime_ports.rs` / `session_run/mod.rs` 注释 | 改为「缺省 runtime，legacy 一个版本回退窗口」，并写明压缩不接入的原因与后续归属 |

**与 §八 验收标准的偏差（显式记录，不沉默偏离）**：

- 标准 3「主会话内 `run_agent_loop*` 直调为 0」：legacy 分支仍直调，**删除 legacy 前不成立**；
- 标准 4「legacy 分支在一个版本后删除」：已排期，删除时以新 ADR 或 ADR-002 补充记录。

**验证**（2026-12-21 实测）：

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 回归（缺省 = runtime） | `$env:AVA_SESSION_DRIVER="runtime"; cargo test -p ava-server --lib` | 1531 passed / 0 failed |
| 回归（回退 legacy） | `$env:AVA_SESSION_DRIVER="legacy"; cargo test -p ava-server --lib` | 1531 passed / 0 failed |
| 驱动选择单测 | `cargo test -p ava-server --lib -- session_run::driver` | 3 passed（缺省/空/未知 → Runtime；`legacy`/含空白 → Legacy） |
| clippy | `cargo clippy -p ava-server --all-targets` | 仅改动前既有 `redundant clone`（`agent_team/*_tests.rs`、`sessions/tests.rs`），改动文件零告警 |
| 交互回归（缺省 runtime，未设 `AVA_SESSION_DRIVER`） | `.\dev.ps1` + 浏览器 `http://localhost:1234/`，local 供应商真实调用 | 新建会话 →「用一句话介绍你自己」中文流式回答（已完成 5s，无报错）→「列出工作目录前 5 项」出现 `ListDir` 工具卡并列出 5 条具体条目（已完成 5s）→ 刷新后两条消息与工具卡片完整保留 |

**后续（独立变更）**：① 删除 legacy 分支与 `AVA_SESSION_DRIVER`；② 门面提供 `transform_context` 组合能力后，把压缩工厂接回并删宿主侧策略缓存，届时才真正消掉压缩双份归属。

### 10.8 S6 落地记录：压缩归属收敛（2026-12-21）

落实 §10.7「后续 ②」与 [ADR-002 D4](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-002-main-session-adopts-agent-runtime.md) 的触发条件，决策另立 [ADR-003](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-003-compaction-ownership-moves-under-driver.md)（取代 ADR-002 D4，D1/D2/D3/D5 不变）。

| 项 | 形态 | 说明 |
| --- | --- | --- |
| `hooks::compose_transform_context(inner, outer)` | **新增**公开组合器 | 先 `inner` 后 `outer` 串联；门面与宿主两端复用同一语义 |
| `agent_runtime::mount_compaction_context` | 新增私有 | 宿主已挂 `transform_context` 则组合（策略内层、宿主外层），未挂则直用；`run`/`drive` 步骤 3.5 共用，取代原 `config.hooks.transform_context = Some(strategy.hook())` 的覆盖写法 |
| `session_run::hooks::compose_transform` | **去参**（原 `Option<TransformContext>`） | 只做 drain pending 落盘 `append_user_meta` + injected 重放，压缩不在此手挂 |
| `session_run/mod.rs` 装配处 | `Some(wiring.compose_transform())` | 删除 `map(CompactionStrategy::hook)` 组合与随之无用的 import |
| `assembly::runtime_ports::static_compaction_factory` | **恢复**（§10.7 曾删） | 返回宿主已装配的同一 `Arc<CompactionStrategy>`，不新建策略/缓存 |
| `driver::facade_runtime(handle)` | 新增私有 | `AgentRuntime::new(facade_deps(handle)).without_inbox()`；`handle.compaction` 为 `Some` 时 `.with_compaction(static_compaction_factory(..))` |
| `driver::legacy_config(handle, config)` | 新增私有 | 克隆 `LoopConfig`，把 `strategy.hook()` 组合到宿主注入钩子内层；legacy 三类入口改用 `&config` |
| harness 单测 | 新增 2 个 | `compose_transform_context_runs_inner_before_outer`（顺序）、`mount_compaction_context_composes_with_host_hook_instead_of_overwriting`（不覆盖宿主钩子） |

**验证**（2026-12-21 实测）：

| 项 | 命令 | 结果 |
| --- | --- | --- |
| harness 全量 | `cargo test -p ava-harness` | 全绿（lib 577 passed / 3 ignored，含新增 2 例；集成套件全绿） |
| 回归（缺省 runtime） | `$env:AVA_SESSION_DRIVER="runtime"; cargo test -p ava-server --lib` | 1531 passed / 0 failed |
| 回归（回退 legacy） | `$env:AVA_SESSION_DRIVER="legacy"; cargo test -p ava-server --lib` | 1531 passed / 0 failed |
| clippy（harness） | `cargo clippy -p ava-harness --all-targets` | 无 error / warning |
| clippy（server） | `cargo clippy -p ava-server --all-targets` | 仅改动前既有项（`bridges/approval.rs`、`sessions/messages.rs`、`sessions/mod.rs` 的 3 条 warning；`auto_reviewer_smoke_local.rs` 的 `await_holding_lock`；`agent_team/{migrate,store}_tests.rs`、`sessions/tests.rs` 的 `redundant clone`），改动文件零告警 |

**行为不变项**：注入位置仍随请求漂移（设计 §8）；压缩仍在注入**之前**（策略内层），即 pending 注入内容不被当轮压缩；宿主的 `context_usage` / 手工 `compact_context` / `prompt_too_long` 自愈仍用同一策略实例。

**剩余偏差**：验收标准 3（主会话 `run_agent_loop*` 直调为 0）与标准 4（删除 legacy）仍待 legacy 删除时收口；`AVA_SESSION_DRIVER=legacy` 路径的压缩挂载逻辑需与 runtime 同步维护至删除为止。

### 10.9 端到端交互回归（2026-12-21）

dev 实例（边车 8765 / Vite 1234，`AVA_HOME=.ava-test`）重启后逐项验证：

| 项 | 操作 | 结果 |
| --- | --- | --- |
| 基础问答 | 新建会话提问 | PASS（回复正常，约 4s） |
| 工具调用 | 要求模型执行 shell 命令 | PASS（PowerShell 工具退出码 0，轨迹面板显示 2 轮 / 1 工具） |
| 上下文占用 | 输入区工具条 | PASS（显示压缩按钮 6% + 缓存命中 0%） |
| 手动压缩（`/compact`） | 回合收口后点击压缩 | **FAIL → 修复后 PASS**（见下） |
| 常驻续轮 | 压缩后再发消息 | PASS（会话继续正常应答） |

**发现缺陷（非 S6 引入）**：`POST /v1/sessions/{id}/compact` 在常驻会话中**恒定** 400「会话正忙，请等待当前回合结束后再压缩」。

- 根因：手动操作守卫只判 `busy_sessions.contains_key(id)`，而常驻（resident）会话在每轮收口时由 `session_run/mod.rs::on_run_boundary` 写入 `BusyKind::ResidentIdle`（run 存活、无进行中回合）；`SessionRuntime::running_sessions` 却把 `ResidentIdle` 过滤掉不下发。二者口径不一致 → UI 看不到运行中，压缩却被判忙。同源误判还波及 `retry`（「会话正忙，无法重试」）与 `fork`（「会话运行中…」）。
- 引入时间：`ResidentIdle` 由 `66d29edd`（2026-11-30，「新增常驻空闲会话状态」）引入，守卫判据自 `404352c1`（2026-09-27，S5 抽取）前即存在，二者叠加形成缺陷；S6 未触及该判据。
- 修复：`sessions/types.rs` 新增 `BusyKind::blocks_manual_action()`（仅 `Turn` / `Compacting` 阻塞，`ResidentIdle` 放行，与 `running_sessions` 同口径），`compact` / `retry` / `fork` 三处守卫改用该谓词。

**修复验证**：`cargo test -p ava-server --lib` 1531 passed / 0 failed；`cargo clippy -p ava-server --lib` 仅改动前既有 3 条 warning（`bridges/approval.rs`、`sessions/messages.rs`、`sessions/mod.rs:716`）；边车重建并在常驻会话（先发一轮 → 待 `/v1/sessions/running` 不再列出该会话 → 调 `/compact`）实测返回 `200 {"ok":true}`，压缩后会话继续可对话。

### 10.10 S7 legacy 驱动下线（ADR-004，2026-12-21）

落实 §10.7 / §10.8 登记的「后续 ①」与 §八 验收标准 4，决策另立 [ADR-004](file:///c:/workspace/SuperAI4/ava/docs/decisions/adr-004-retire-legacy-session-driver.md)（取代 ADR-002 D1；D2/D3/D5 与 ADR-003 结论不变）。

| 项 | 形态 | 说明 |
| --- | --- | --- |
| `SessionDriver` 枚举 + `impl`（`from_env` / `from_value`） | **删除** | 主会话执行路径不再由进程环境变量决定，`AVA_SESSION_DRIVER` 开关一并移除 |
| `driver::legacy_config` | **删除** | legacy 专用的「把压缩 hook 组合回宿主 `transform_context` 内层」逻辑随之消失；压缩只剩 `facade_runtime` 的 `.with_compaction(static_compaction_factory(..))` 一处挂载 |
| `run_session_loop` / `run_resident_loop` / `run_continue_loop` | **去 `driver` 形参** | 三入口体只保留原 `Runtime` 分支（门面 `run` / `drive` / `resume`），`match` 拆平，无残留空分支 |
| `session_run/mod.rs` | 删 `session_driver` 形参（`resident_self_heal`）、两处 `SessionDriver::from_env()`、`tracing::debug!(driver = ...)` 选择日志 | `SessionRunHandle` 未持有该字段，无需改动句柄结构 |
| `session_run/driver_tests.rs` | **删除文件** | 原仅含 3 个 `from_value` 单测；`driver.rs` 末尾的 `#[cfg(test)] #[path] mod tests;` 挂载同步删除 |
| `driver.rs` 模块文档 | 重写 | 只描述「按门面装配执行一次性 run / 常驻 run / 续跑」，压缩由门面挂载（`facade_runtime` + `with_compaction`，ADR-003） |
| 注释措辞 | `assembly/runtime_ports.rs` 模块头、`session_run/e2e_tests.rs` per-run spawn 用例说明、`session_run/{mod,hooks}.rs` 中描述 legacy 分支的注释 | 去掉「`AVA_SESSION_DRIVER` 缺省 runtime」「legacy 在 driver 内自行组合压缩」「两条路径各挂一次」等表述，只描述门面路径 |

**验收标准收口情况（§八）**：

- 标准 3「server 内主会话对 `run_agent_loop*` 直调为 0」：**已收口**。`session_run/*` 内已无 `run_agent_loop*` 调用（仅注释中保留行为等价说明）；
- 标准 4「legacy 分支在一个版本后删除」：**已收口**（本变更，提前于正式发布，理由见 ADR-004 背景）；
- 保留项：`welcome/agent.rs:79` 与 `memory_pipeline.rs:381` 的 `run_agent_loop` 直调**仍保留**（非主会话路径，按既有 TODO 处理）。

**验证**（2026-12-21 实测）：

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 编译 | `cargo build -p ava-server --lib` | 通过，无 warning |
| 回归 | `cargo test -p ava-server --lib` | **1528 passed / 0 failed**（基准 1531 减去已删的 3 个 `SessionDriver::from_value` 单测） |
| clippy | `cargo clippy -p ava-server --lib` | 仅改动前既有 3 条 warning（`bridges/approval.rs:383` 的 `question_mark`、`sessions/messages.rs:267` 的 `bind_instead_of_map`、`sessions/mod.rs:716` 的 `too_many_arguments`），**无新增** |
| 残留引用 | `rg -n "SessionDriver\|session_driver\|AVA_SESSION_DRIVER" crates/` | 代码内 **0** 命中（仅历史文档/ADR 记录保留） |

**行为不变项**：三类入口的装配归属、压缩挂载点、事件序列与 sink 语义均未改动；`SessionRunHandle` 结构不变，`prompt_too_long` 自愈与 `resident_self_heal` 的调用顺序不变。

### 10.11 S7 后功能回归（交互检查，2026-12-21）

环境：`cargo build -p ava-server`（debug）重建 → 覆盖 `ava-app/src-tauri/resources/ava-server.exe` → 重启边车（背 `AVA_HOME=c:\workspace\SuperAI4\.ava-test`，8765），前端 Vite 1234 沿用既有实例。

| 层 | 检查项 | 结果 |
| --- | --- | --- |
| 单测/集成 | `cargo test`（workspace 全量） | 全绿，0 failed（`ava-server` lib **1528**、`ava-harness` lib **577** + 3 ignored、`ava-skill-learning` **87**，其余 target 均 ok） |
| 会话回合 | `POST /v1/sessions/{id}/send` → 轮询 `GET /v1/sessions/running` 至不列出 | 200，回合正常收口 |
| 上下文统计 | `GET /v1/sessions/{id}/context-usage` | 200，`used_tokens=11459 / max_tokens=200000（6%）` |
| 手动压缩（空闲） | `POST /v1/sessions/{id}/compact` | **200 `{"ok":true}`**（`ResidentIdle` 放行，§10.9 修复保持有效） |
| 压缩互斥 | 压缩进行中再次 `compact` | 400「会话正忙，请等待当前回合结束后再压缩」；期间 `running` 返回 `session_phases[id]="compacting"` |
| 重试守卫 | 回合进行中 / 空闲时 `POST /retry` | 400「会话正忙，无法重试」/ 400「末轮不可重试（仅可重试错误回合）」 |
| 分支守卫 | 回合进行中 `POST /fork` | 400（带 `message_id` 时命中忙判；不带则先由 `missing message_id` 参数校验拦截，属预期顺序） |
| 分支正常路径 | 空闲 `POST /fork {message_id}` | 200，派生新会话；验证后已 `archive` + 删除清理，未污染会话列表 |
| 中断 | `POST /interrupt` | 200 `{"ok":true}`，随后会话回到空闲 |
| 端点探活 | `/v1/models`、`/v1/skills`、`/v1/mcp/servers`、`/v1/agents`、`/v1/plugins`、`/v1/sessions/archived`、`/v1/auth/me`、`/v1/notifications` | 全部 200 |
| 桌面端 UI | 浏览器访问 `http://localhost:1234/`：应用壳渲染 → 会话列表（工作空间分组）→ 消息历史/过程详情/轮次导引渲染 → 输入 `hi` 发送 → 助手气泡流式 → 终态 | 通过；console 无 error（仅 framer-motion 的 reduced-motion 提示），网络无 4xx/5xx |

结论：S7 删除 legacy 驱动后，会话 run / 常驻 / 续跑、压缩、重试、分支、中断与前端交互均无回归；本轮未发现新增缺陷。检查过程中出现的一次「空闲 compact 400」经回溯为验证脚本把 `running` 响应按数组解析导致提前判定「已空闲」，实际回合仍在运行，属脚本问题而非产品缺陷。



