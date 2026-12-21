---
title: ADR-002：thinking_format 由模型测试时自动探测写入，前端不做手选下拉
description: 决定 thinking_format 的来源优先级为「显式配置 > 测试时自动探测 > 缺省 DeepSeek」，在模型「测试」链路用 reasoning_tokens 信号实测关思考是否生效并落库，取代 ADR-001 D7 的前端下拉方案。
keywords: ADR, ThinkingFormat, 自动探测, reasoning_tokens, 模型测试, 认知门槛, ava-providers
author: AI 助手
date: 2026-12-20
status: accepted
category: decisions
supersedes: adr-001-thinking-format-per-route.md（仅 D7）
---

# ADR-002：thinking_format 由模型测试时自动探测写入，前端不做手选下拉

## 状态

已采纳（accepted）。落地范围：`ava-providers`（探测函数）、`ava-server`（测试链路落库）、`ava-app`（只读展示）。
本决策仅替代 [ADR-001](adr-001-thinking-format-per-route.md) 的 D7；ADR-001 的 D1–D6（枚举、渲染点、透传链、`Unsupported` 语义、审核器接线）继续有效。

## 背景

ADR-001 D7 原计划由前端暴露 `thinking_format` 下拉让用户手选。实际使用中该选择认知门槛高：用户既不知道「vLLM 网关忽略 `thinking.type`」这类事实，也无法从界面上判断选错的症状（请求成功但仍在思考，只表现为延迟变高）。

对 deepseek-harness 的查证（`packages/llm/llm-pi-ai/src/catalog.ts`、vendored `pi-ai/dist/api/openai-completions.js`）：dsh 添加供应商时**没有** `thinkingFormat` 的设置项，其 `detectCompat(model)` 只按 provider / base_url 硬编码启发式（`deepseek.com` → deepseek，zai / together / ant-ling / openrouter 各一档，其余 openai 不下发），`getCompat()` 取 `model.compat.thinkingFormat ?? detected.thinkingFormat`，catalog 的 `thinkingFormat: 'offer'` 只允许 profile 覆盖。**dsh 无运行时探测**，内部手写 profile 属专家路径。

本轮真实实测（2026-12-20，local 供应商 `172.17.114.48/v1`，vllm-0.30.0 / `Qwen3.8-27B`，prompt `What is 17*23? Reply with the number only.`，`max_tokens=128`，非流式）：

| 下发形态 | 耗时 | `usage...reasoning_tokens` | `message.reasoning` 长度 | 是否关掉思考 |
| --- | --- | --- | --- | --- |
| 基线（无开关） | 917ms | 29 | 64 | — |
| `thinking:{"type":"disabled"}` | 1031ms | 46 | 136 | ❌ 被忽略 |
| 顶层 `enable_thinking:false` | 1075ms | 46 | 138 | ❌ 被忽略 |
| `chat_template_kwargs:{"enable_thinking":false}` | 484ms | 0 | 0（字段缺失） | ✅ |

结论：思考开关是否生效在响应里**可观测**——思考开时 `reasoning_tokens > 0` 且 `message.reasoning` 非空；关思考生效时 `reasoning_tokens == 0` 且 reasoning 字段为空/缺失。这给「测试时探测一次」提供了可靠信号。

## 决策

### D1

`thinking_format` 的来源优先级固定为：

**显式配置（`capabilities.thinking_format` 已为 `Some`）> 模型测试时自动探测写入 > 运行时缺省 `DeepSeek`。**

显式配置永不被探测覆盖；探测只在 `thinking_format` 为 `None` 时执行。

### D2

新增 `ava_providers::openai_compat::probe_thinking_format(base_url, api_key, model, sampling) -> Option<ThinkingFormat>`，单次探测最多 4 个请求（基线 1 + 候选形态至多 3），每个请求带超时（≤15s），`max_tokens` 取足够观察思考的值（64–128，不复用 `probe_capabilities` 的 `max_tokens:1`），并注入路由的 `sampling.temperature/top_p`。

判定规则：

1. **基线无推理信号**（`reasoning_tokens` 缺失或为 0，且无 `reasoning/reasoning_content`）→ 返回 `None`（模型不思考或网关不返回该字段），不写库，宁缺勿错；
2. 基线有推理信号 → 依次对候选形态 `QwenChatTemplate`、`DeepSeek`、`Qwen` 下发关思考开关，第一个满足「`reasoning_tokens == 0` 且 reasoning 字段为空/缺失」的形态即为结果；
3. 所有候选都不生效（模型仍在思考）→ 返回 `Some(ThinkingFormat::Unsupported)`；
4. 单个候选请求非 2xx 或超时 → 视为该候选无效，继续下一个。

探测自带 HTTP（不经过 `parse_response` / SSE `translate`），所以无需给 `Usage` 新增 `reasoning_tokens` 解析字段。

### D3

探测挂载在现有模型「测试」链路：`ava-server` 的 `probe_capabilities_persist`。早期设计早退条件为 `tools && vision` 均已知即跳过；改为按维度独立判断：tools/vision 齐备仅跳过 `probe_capabilities`，`thinking_format.is_none()` 仍执行探测。探测成功写入 `capabilities.thinking_format`，并把 `probed` 列表加一项中文「思考开关协议」（前端 toast 展示）。

### D4

`ava-app` 模型管理**不提供手选下拉**；`ModelDetailPanel` 能力区只读展示 `capabilities.thinking_format` 及其线协议含义（`qwen_chat_template` → `chat_template_kwargs`、`deepseek` → `thinking.type`、`qwen` → `enable_thinking`、`unsupported` → 不支持开关），未设置时显示「缺省按 DeepSeek 形态」；`ModelEditModal` 不暴露该字段，保存时以 `{ ...record.capabilities }` 为底原样保留已有值。需要覆盖的用户仍可在模型配置 JSON 手写（ADR-001 D7 保留的专家路径）。

## 备选方案与否决理由

**A. 纯 dsh 启发式（只按 provider / base_url 硬编码，不做探测）** —— 否决。启发式无法覆盖自托管 vLLM、企业内部网关这类 base_url 无特征的场景（本轮 local 供应商就是典型），且判断错误时不可观测；可作为无测试时的兜底，但不作为唯一来源。

**B. 运行时首次请求懒惰探测（在 adapter 内对首个请求双发比对）** —— 否决。每条路由的首个真实请求都要额外付出一次上游往返，把延迟和成本转嫁到用户对话主链路上；且探测结果是全局配置，放在请求路径上会引入并发重复探测与状态写冲突。测试链路是用户主动触发的低频动作，语义上更合适。

**C. 前端手选下拉（ADR-001 D7 原方案）** —— 否决。认知门槛高，用户无从判断；选错后症状隐蔽（只是慢），等于把配置负担转嫁给最不了解线协议的人。

**D. 一次请求同时下发全部形态再按响应反推** —— 已于 ADR-001 备选 B 否决：部分网关（OpenAI 官方、火山 Ark）对未知字段直接 400，且无法区分哪个字段生效。

## 后果

- **正面**：添加供应商后点一次「测试」即可自动确定思考形态，审核闸门延迟从 ~4.5s 降到 ~0.6s 无需用户理解线协议；探测结果落库可见可审，选错可排查。
- **负面**：模型测试由 2 个请求变为至多 6 个请求，耗时上限上升（受超时保护）；对不返回 `reasoning_tokens` 与 `reasoning` 字段的网关探测返回 `None`，仍退回缺省 `DeepSeek` 形态（与现状一致）；`Unsupported` 若被自动写入，审核器按 ADR-001 D5 降级 warn。
- **待办**：`effective_for` 的启发式缺省（按家族/模型名推断，如 `qwen` 家族在 dashscope 走 `Qwen`）本轮未做，若线上出现「未测试即走审核闸门」的延迟问题再补；`thinking_required` 用户侧接线未接（恒 `false`）。
- **触发重审条件**：出现网关需要在同一路由上按模型切换不同思考形态（per-model 探测仍可覆盖）；或上游响应中不再区分 `reasoning_tokens`，信号失效需另寻判据。

## 验证方式

1. **单测**（`ava-providers/src/openai_compat_tests.rs`）：原始响应解析函数对「reasoning_tokens 缺失 / >0 / ==0 + reasoning 非空 / ==0 + reasoning 缺失」的判定断言；候选形态请求体断言（每个候选只下发自己的字段）。
2. **回归**：`cargo test -p ava-providers -p ava-harness -p ava-server --lib` 全绿；未测试路由行为不变（缺省 `DeepSeek`）。
3. **真实冒烟**（local 供应商）：对 local 路由跑模型「测试」，断言落库 `capabilities.thinking_format == "qwen_chat_template"` 且 `probed` 含「思考开关协议」；再复跑 `ava-server/tests/auto_reviewer_smoke_local.rs`（不设 `REVIEWER_SMOKE_THINKING_FORMAT`），断言审核耗时 < 1.5s、判定与开启思考时一致。
4. **显式优先**：手工给某路由写 `thinking_format: "qwen"` 后重跑测试，断言值保持 `qwen` 不被探测覆盖。
5. **前端**：`npx tsc --noEmit` 通过；详情面板在 `thinking_format` 为空 / 各取值下展示对应中文说明。
