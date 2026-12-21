---
title: ADR-001：思考开关的线协议形态按路由声明，不在 adapter 内硬编码
description: 决定把「关闭/开启思考」的 JSON 字段形态从 adapter 硬编码提升为 per-route 能力声明（ThinkingFormat 枚举），沿 stream_usage 同一条链路下发；缺省保持 DeepSeek 形态以确保零回归。
keywords: ADR, ThinkingFormat, 关思考, enable_thinking, chat_template_kwargs, per-route, ava-providers
author: AI 助手
date: 2026-12-20
status: accepted
category: decisions
superseded-by: adr-002-thinking-format-auto-detect.md（仅 D7）
---

# ADR-001：思考开关的线协议形态按路由声明，不在 adapter 内硬编码

## 状态

已采纳（accepted）。落地范围：`ava-providers`（渲染契约）、`ava-harness`（请求透传）、`ava-server`（能力映射与审核器接线）。

## 背景

`MessageRequest` 已具备中立的思考语义（`thinking: Option<ThinkingConfig>`、`reasoning_effort: Option<ReasoningEffort>`，`Off` 表示显式关思考），但**线协议形态在各 adapter 内写死**，且并不通用：

| adapter | 当前下发的关思考字段 | 形态 |
| --- | --- | --- |
| `openai_compat.rs`（`protocol=openai` 族，含 volcengine/deepseek/kimi/zhipu/minimax） | `thinking:{"type":"disabled"}` | DeepSeek 形态 |
| `dashscope.rs` | `enable_thinking:false` | Qwen 顶层形态 |
| `anthropic.rs` | 不渲染 | 省略即不思考 |
| `gemini.rs` | 不渲染 | Gemini 2.5+ 默认动态思考 |

实测（2026-12-20，local 供应商 `172.17.114.48`，vllm-0.30.0 / `Qwen3.8-27B`，同一审核 prompt）：

| 线协议形态 | 耗时 | 是否真正关掉思考 |
| --- | --- | --- |
| `chat_template_kwargs:{"enable_thinking":false}` | **551ms** | ✅ |
| `thinking:{"type":"disabled"}` | 2943ms | ❌ 被忽略 |
| 顶层 `enable_thinking:false` | 2942ms | ❌ 被忽略 |

即：`openai_compat` 对 vLLM 类网关下发的 `thinking.type` **语义上正确、效果上无效**，模型仍在思考。这不影响正确性，但直接抬高延迟——审核闸门单次约 4.5s（开思考）vs 0.78s（关思考），是 ADR-020 D6 把超时从 5s 提到 10s 的直接原因。

约束：`ava-app` 前端模型管理已有「高级配置」面板（sampling 等），能力表 `ModelCapabilities` 已承载 `stream_usage` 这类 per-route 兼容性声明，具备同构扩展位。跨 3 crate 的契约变更，按规范须先记 ADR。

## 决策

### D1

新增枚举 `ThinkingFormat`，四变体，每个变体对应**一个**明确的线协议形态：

| 变体 | 开思考 | 关思考 |
| --- | --- | --- |
| `DeepSeek` | `thinking:{"type":"enabled"}` | `thinking:{"type":"disabled"}` |
| `Qwen` | `enable_thinking: true` | `enable_thinking: false` |
| `QwenChatTemplate` | `chat_template_kwargs:{"enable_thinking":true}` | `chat_template_kwargs:{"enable_thinking":false}` |
| `Unsupported` | 不下发任何开关字段 | 不下发，且思考语义由 `validate_thinking` 显式拒绝 |

### D2

`MessageRequest` 新增 `thinking_format: Option<ThinkingFormat>`；`None` 时渲染器按 `DeepSeek` 处理，**保持当前行为零回归**。不允许一个请求同时下发多种形态。

### D3

渲染点唯一：`openai_compat::render_compat_body` 是 `protocol=openai` 族的**唯一**思考渲染处，按 `thinking_format` 分派。`dashscope.rs` 保留现有 `enable_thinking` 渲染（语义等价 `Qwen`），不改为走 `render_compat_body`——它有自己的 body 构造，为避免重复渲染不做收敛。

### D4

能力声明沿既有 `stream_usage` 同构链路透传，不新增旁路：

```
ModelCapabilities.thinking_format (ava-providers)
  → LoopConfig.thinking_format            (ava-harness/src/config.rs, assembly/mod.rs 映射)
  → LlmRequestContext.thinking_format     (ava-harness/src/stream.rs)
  → MessageRequest.thinking_format        (provider_adapter::build_request)
  → render_compat_body 分派
```

### D5

`Unsupported` 与「静默丢弃」互斥：

- 用户显式选择思考档位（含 `Off`）而路由声明 `Unsupported` → `validate_thinking()` fail-loud，复用现有 `MessageRequest::validate_thinking` 的报错路径；
- 内部调用方（如 AI 审核器）在 `Unsupported` 路由上**不降级报错**，只 `tracing::warn!` 记一次并放弃关思考（审核失败会转人工卡，与「减少打扰」矛盾）；
- 调用方区分方式：`MessageRequest` 新增 `thinking_required: bool`，`false` 表示「能关则关，不能关就算了」。

### D6

AI 审核器（`LlmAutoReviewer`）的关思考必须真正生效：`sessions/handle_assembly.rs` 构造审核器时，从同一份 `resolved.capabilities` 取 `thinking_format` 传入，避免「审核器只有 `Arc<dyn Provider>` + model 字符串、拿不到路由协议」的现状。取不到时退回 `DeepSeek` 形态（现状）并 warn。ADR-020 D6 的 10s 超时保留为兜底，不下调。

### D7

第一版只在后端与能力表落地，`ava-app` 模型管理先不暴露下拉；用户在模型配置 JSON 中手写 `thinking_format` 即生效。前端表单另立任务。

## 备选方案与否决理由

**A. 每个供应商写独立 body renderer（dsh 的协议族独立 renderer 路线）** —— 否决。dsh 有 6+ wire protocol 且每协议一个 vendored 文件；ava 只有 9 个 adapter、其中 6 个共用 `render_compat_body`，拆 renderer 会让「同一协议族内厂商差异」变成重复代码，维护成本高于收益。

**B. 一次请求同时下发所有已知形态**（`thinking` + `enable_thinking` + `chat_template_kwargs` 全塞）—— 否决。vLLM 对未知字段默认忽略，但 OpenAI 官方与火山 Ark 对未知字段直接 400；且无法通过响应判断哪个字段生效，出问题不可诊断。

**C. 不改 provider，仅靠 ADR-020 的 10s 超时兜底** —— 部分采纳，作为兜底而非方案。它保住正确性但不解决 4.5s→0.55s 的近 6 倍延迟差，而审核闸门在每次 Critical 调用前同步阻塞用户。

**D. 改 `dashscope` 让它统一承载所有形态**（把 `render_compat_body` 收敛到 dashscope 的 body 构造）—— 否决。混淆两个 adapter 的职责边界，且 dashscope 的 body 与 OpenAI 兼容体在 tools/response_format 上已有分叉。

## 后果

- **正面**：vLLM / 自托管 / 第三方兼容网关可真正关思考，审核延迟从 ~4.5s 降到 ~0.6s；思考形态成为**可观测的配置项**而非散落在 adapter 里的隐式约定；新增供应商只需在能力表选一个枚举值，不必改 Rust 代码。
- **负面**：跨 3 个 crate 新增 6 个字段透传点，属于机械性样板（与 `stream_usage` 一致）；能力表缺省值若填错，表现是「请求成功但仍在思考」，只能靠延迟观测发现——需在模型管理界面给出提示文案；`Unsupported` 语义引入 `thinking_required` 新字段，增加一个请求级布尔。
- **待办**：前端模型管理暴露 `thinking_format` 下拉（D7，另立任务）；`gemini` 的默认动态思考问题本轮不处理——它需要 `thinkingConfig.thinkingBudget=0` 形态，归入后续「按协议族扩展 format」议题。
- **触发重审条件**：出现两个以上供应商要求同一协议族内**互斥**的思考形态且无法用枚举表达；或 OpenAI 官方开始拒绝 `thinking` 字段（届时 `DeepSeek` 缺省值需改为 `Unsupported`）。

## 验证方式

1. **单测**（`ava-providers/src/openai_compat_tests.rs`）：4 种 format × {`thinking: None`, `Enabled`, `Disabled`, `reasoning_effort: Off`} 的 body 断言，逐一验证字段名、字段值、以及「不额外下发其他形态字段」。
2. **fail-loud 单测**（`types_tests.rs`）：`Unsupported` + `thinking_required: true` + `thinking: Disabled` → 断言报错；`thinking_required: false` → 断言不报错且不下发字段。
3. **真实冒烟**（复跑 `ava-server/tests/auto_reviewer_smoke_local.rs`）：把 local 路由配成 `QwenChatTemplate`，断言审核 prompt 的 `reasoning_tokens == 0` 且耗时 < 1.5s，判定结果与开启思考时一致（`allow` 场景仍 `allow`，`deny` 场景仍 `deny`）。
4. **回归**：`cargo test -p ava-providers --lib` 与 `cargo test -p ava-server --lib` 全绿；未声明 `thinking_format` 的既有路由行为不变（由 D2 的缺省值保证）。
