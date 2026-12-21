---
title: ava Agent Harness 整体分层设计：单一执行入口 + 契约层下移 + 宿主掌握模型
description: 从整体架构角度给出 ava Agent Harness 的目标分层（契约层 / 内核 / 装配层 / 宿主设施层），评估各层收敛的风险等级，并说明为何"只做去目录化"属于缝补而整体设计必须解决双执行入口。
keywords: 分层设计, Agent Harness, 单一执行入口, 契约层, ava-models, transcript, 模型解析, 风险评估, SDK
author: AI 助手
date: 2026-12-20
updated: 2026-12-20
status: review
category: design
---

# ava Agent Harness 整体分层设计

> 事实依据：ava 仓 2026-12-20 源码实测；对照 dsh / OpenWorker 的实现（见 §2）。本文回答两个问题：**这轮改造风险有多高**、**整体目标架构应该是什么**。

## 1. 结论先行：风险分级

| # | 改造项 | 编译/回归面 | 风险 | 判别依据 |
| --- | --- | --- | --- | --- |
| A | 内核去目录化（`ModelContext` 取代 `ModelCapabilities`） | `ava-harness` 内仅 **3 处**引用静态表（`compaction/window.rs:83`、`compaction/tokens.rs:44,57`）+ `ResolvedModel` 一个字段 | **低** | 行为等价（server 继续传同一份窗口值），可单 crate 测试验证 |
| B | 抽 `ava-contract`（`types` / `provider` 契约上移） | harness 22 处 `ava_providers::` 引用（**19 处只用 `types`/`provider`**）+ providers 自身 + server 侧 173 处目录类引用 | **中** | 纯导入改名，编译器全量护航；须一次做完避免双源 |
| C | 拆 `ava-models`（目录/能力/同步/定价迁出 providers） | 173 处 / 40+ 文件（`providers/model_store.rs`、`router.rs`、`routes/models.rs`、`creative.rs`、`ava-creative`、`ava-audio`、`ava-comfy`） | **中低** | 机械迁移 + Cargo 依赖调整 |
| D | `transcript` 出内核（store trait + 默认实现） | harness 内 5958 LoC + 外部 205 处 / 40+ 文件 | **中高** | 触碰规则 §5.4「唯一权威」条款；需区分「内核追加日志」与「server 索引查询」 |
| E | 主会话并入 `AgentRuntime`（消除双执行入口） | `session_run` 12523 LoC + `sessions` 12739 LoC，166 处 harness 引用横跨 19 文件 | **高** | 唯一需要整体设计、无法靠改名完成的部分 |
| F | 装配下沉为 `ava-runtime` | `assembly` 4580 + `bridges` 2731 + 部分 `providers` 2977 | **中高** | 与 E 强耦合，应同批设计、分批落地 |

**回答"风险有多高"**：A–D 是可控的工程迁移（风险中低，靠编译器和现有测试即可验证）；真正的风险集中在 **E/F**，而 E 恰好是"只做 A–D 就算缝补"的原因——A–D 修的是症状（内核知道模型名、内核写文件），E 修的是病因（**内核已有唯一执行入口，主链路却绕过它**）。

## 2. 结构性问题：不是"装配太重"，而是三处结构性缺陷

### S1 双执行入口：唯一循环存在，但主链路不走它

- `AgentRuntime`（`agent_runtime/mod.rs`，704 行）已是完整 agent 循环：`run`/`drive`、inbox（`steer`/`followup`/`inject`）、`phase`/`when_idle`、`compact_context`、overflow 重试；底层 `runner.rs`（883）+ `tools_exec.rs`（444）。
- 但全仓 **只有 `ava-server/src/subagent/host.rs:574` 用它**。
- 主会话链路（`session_run` + `sessions`）自己编排 harness 零件：直接持有 `transcript::Session`、`compaction::CompactionStrategy`、hooks、sinks（`sessions/handle_assembly.rs:24-47,69,894-895`），166 处引用横跨 19 文件。

后果：模型解析、工具装配、提示词分节、审批判定在「装配层」与「循环内部」各有一套理解，任何一处调整都要在两条链路上重复验证——这正是"缝缝补补"的物理来源。

### S2 依赖方向错：内核编译依赖"供应商与模型目录"

- `ava-harness` → `ava-providers`：22 处引用中 **19 处只要 `types` / `provider` 契约**（`ToolDefinition`、`InputMessage`、`StreamEvent`、`Provider`），**3 处要能力静态表**（`compaction/window.rs:83`、`tokens.rs:44,57`）。
- 也就是说：内核本可以只依赖一组合约类型，却因为"types 和模型目录住在同一个 crate"而被整体拖进来。

### S3 持久化在核内：内核 18% 的代码在做文件 IO

- `transcript` 5958 LoC（内核合计约 32.4k LoC，占 18%），jsonl 直写。
- 对照：dsh 的 loop 只 `session.append`（内存日志），持久化是插件（`core/session-store/src/index.ts:2-4` 原文 "Persistence is a plugin concern"）；OpenWorker 直写 sqlite 但保留 `StateStore` 接缝（`store.rs:259-595`）。

## 3. 目标架构

```
L4 宿主 / 产品
   ava-app(Tauri)   ava-server(HTTP/WS · 用户 · 认证 · workspaces · 计费)   ava-cli   SDK 消费者
        └────────────── 只允许通过 ava-runtime 消费内核 ──────────────┘
L3 装配层（SDK 本体）：ava-runtime
   模型解析(ResolvedModel) · 工具注册表装配 · 提示词分节 · 审批策略
   会话生命周期 · compaction 策略 · store 构造 · 事件投影
L2 内核：ava-harness（零 IO · 零模型知识 · 零装配）
   唯一入口 AgentRuntime::drive(句柄, 日志, 工具源, hooks/sinks) → 事件流
L1 设施（宿主职责，可替换）：ava-providers(线协议) · ava-models(目录/能力/同步/定价) · ava-session-store
L0 契约：ava-contract（纯类型 + trait，无 IO 无网络）
```

### 职责表

| 层 | 拥有 | 明确不拥有 |
| --- | --- | --- |
| `ava-contract` | `MessageRequest`/`StreamEvent`/`Usage`/`ToolDefinition`、`LlmStream`、`TranscriptStore`、`ModelContext`、`ToolSource`、hook/sink 类型 | 任何 IO、任何供应商实现、任何默认值策略 |
| `ava-harness` | 循环、工具执行（`tools_exec`）、compaction 算法、inbox/steer、hooks 调度、事件产出 | 模型目录、凭据、文件路径、用户概念、供应商名判定 |
| `ava-runtime` | 模型解析、工具装配、提示词、审批、会话生命周期、事件投影、SDK 面 | 用户/认证/workspaces（`ava-server`）；具体 wire 编解码（`ava-providers`） |
| `ava-providers` | wire 编解码、SSE、transport 重试、`Provider` 实现 | 模型目录、窗口表、定价、同步 |
| `ava-models` | 目录、能力、窗口/价格、`model_sources`/`discovery`、创作供应商判定 | 网络请求实现（用 providers 的 wire） |
| `ava-session-store` | `TranscriptStore` 实现（jsonl / sqlite / postgres）、索引 | 循环逻辑、事件语义 |

### 四条不可越界规则（可机械检查）

1. `ava-harness` **不得**依赖 `ava-providers` / `ava-models` / `ava-server`（只依赖 `ava-contract`）。
2. `ava-harness` **不得**出现 `std::fs` / `tokio::fs` / 具体目录路径（只经 `TranscriptStore`）。
3. `ava-server` **不得**直接 `ava_harness::` 除 `AgentRuntime` 与契约类型之外的零件（违规即 CI 失败）。
4. 模型窗口/能力只有一处来源：装配层传入的 `ModelContext`；内核只读值，缺省用常量（当前 200k/20k，比 OpenWorker 的 128k 更合理）。

## 4. 关键契约

```rust
// ava-contract
pub struct ModelContext {           // 宿主算好、内核只读
    pub bare_model: String,
    pub context_window_in: u32,
    pub context_window_out: u32,
    pub max_tokens_override: Option<u32>,
    pub vision: bool,
}
pub trait LlmStream: Send + Sync { /* 现状保留 */ }
pub trait TranscriptStore: Send + Sync {   // 追加 + 读取，不暴露路径
    fn append(&self, sid: &SessionId, ev: &Record) -> Result<()>;
    fn load(&self, sid: &SessionId) -> Result<Vec<Record>>;
    fn list(&self, filter: Filter) -> Result<Vec<SessionMeta>>;
}
pub trait ToolSource: Send + Sync { /* 现状保留 */ }
```

`ResolvedModel` 保留在 `ava-runtime`（不在契约层），字段改为 `{ llm, context: ModelContext }`；`ProviderResolver::resolve(model: Option<&str>)` 从内核 trait 降级为 `ava-runtime` 内部的装配步骤（对齐 dsh `prepareCall`：内核拿到的是**解析完成的句柄**，不是模型 ID）。

## 5. 收敛路径（三步，终点唯一）

| 步 | 动作 | 完成判据（删除旧路径） |
| --- | --- | --- |
| ① 断依赖 | 抽 `ava-contract`（types/provider trait）→ 拆 `ava-models` → 内核去目录化（`ModelContext`） | `ava-harness` 的 `Cargo.toml` 中 `ava-providers` 一行被**删除**；`compaction` 内 3 处静态表调用**消失** |
| ② 断 IO | `transcript` 实现迁至 `ava-session-store`，内核只留 `TranscriptStore` 消费 | 内核内 `std::fs`/`tokio::fs` 引用为 **0**；规则 §5.4 条款改写为「权威是契约 + 默认实现」 |
| ③ 收入口 | 装配逻辑下沉 `ava-runtime`；`session_run` 改为 `AgentRuntime` 的消费者（事件投影 + sink） | `ava-server` 对 `ava_harness::` 的引用只剩 `AgentRuntime` + 契约类型；`subagent` 与主会话走同一条 drive |

①→②→③ 必须按序（②需要①的契约层承载 store trait；③需要②把会话落盘从"内核自己写"变成"装配层注入"）。三步是同一个目标图的三个切面，不是三次独立修补。

## 6. 风险与缓解

| 风险 | 说明 | 缓解 |
| --- | --- | --- |
| E 步行为漂移 | 主链路有大量隐式行为（队列 journal、autotitle、reminder、resident、changes 记录），迁入 drive 极易丢语义 | 先做"事件等价性对拍"：同一会话输入，旧链路与新链路的 `session_run/event.rs` 输出逐条 diff；再切换默认路径 |
| 迁移期双源 | `ModelEntry`、窗口表、transcript 都可能新旧并存 | 每步以"删除旧路径"为完成判据，禁止保留兼容垫层（ADR-001 的教训） |
| 宿主漏传窗口 | 缺 `ModelContext` 时退化到保守常量 | 装配层校验失败即报错，不静默降级（OpenWorker 的 128k 退化即反例） |
| 内核能力缩水 | 去掉按名启发式后，未知模型精度下降 | 未知模型由 `ava-models` 在装配时补默认 `ModelContext`，内核保持无知 |
| 规则冲突 | §5.4「transcript 唯一权威模块」、§5.2 禁 `async-trait`（harness 现存违反） | 随本设计一并修订 ADR 与规则条款，不静默偏离 |

## 7. 待确认

1. 是否采纳"单一执行入口"为硬约束（`ava-server` 只经 `AgentRuntime` 消费内核）——这是整体设计与缝补的分水岭。
2. `ava-contract` 是新建 crate，还是把 `types`/`provider` 放进已有的 `ava-core` 一类公共 crate。
3. 第③步是否与本轮 SDK 形态决策合并推进（SDK 的公开面基本等于 `ava-runtime` 的 API 面）。
