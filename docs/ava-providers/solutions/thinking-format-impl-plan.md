---
title: 思考开关线协议形态实施方案（thinking_format）
description: 按 ADR-001 落地 per-route 思考形态声明，覆盖契约新增、渲染分派、能力表与装配链路、审核器接线与前端暴露的完整实施步骤与代码骨架。
keywords: thinking_format, ThinkingFormat, 关思考, enable_thinking, chat_template_kwargs, 实施方案
author: AI 助手
date: 2026-12-20
updated: 2026-12-20
status: done
category: solutions
---

# 思考开关线协议形态实施方案（thinking_format）

依据：[ADR-001 思考开关的线协议形态按路由声明](../decisions/adr-001-thinking-format-per-route.md)。

## 一、问题边界

只解决一件事：让「关思考」在不同路由上**真正生效**，而不是长得对、效果没有。

不做的事：不动 `dashscope` 既有渲染、不拆 body renderer、不处理 Gemini 的 `thinkingBudget=0`（另立议题）、不改 `ava-app` 模型管理表单（阶段 3 单独排期）。

## 二、现状链路与改动点

```
ava-providers/capabilities.rs   ModelCapabilities            ← 新增字段（阶段 2）
ava-server/assembly/mod.rs      caps → LoopConfig             ← 新增 1 行映射（阶段 2）
ava-harness/config.rs           LoopConfig.thinking_format    ← 新增字段（阶段 1）
ava-harness/stream.rs           LlmRequestContext             ← 新增字段（阶段 1）
ava-harness/provider_adapter.rs ctx → MessageRequest          ← 新增 1 行（阶段 1）
ava-providers/types.rs          MessageRequest                ← 新增 2 字段（阶段 1）
ava-providers/openai_compat.rs  render_compat_body            ← 按 format 分派（阶段 1）
ava-server/sessions/handle_assembly.rs  LlmAutoReviewer 构造  ← 传入 format（阶段 2）
```

## 三、阶段 1：契约与渲染（可独立合入，缺省零回归）

### 3.1 新增枚举（`ava-providers/src/types.rs`）

```rust
/// 思考开关的线协议形态（per-route 声明）。
///
/// 同一语义（开/关思考）在不同网关要写成不同 JSON。渲染层按本枚举分派，
/// 不允许一个请求同时下发多种形态：严格网关（OpenAI 官方、火山 Ark）对
/// 未知字段直接 400。缺省 [`ThinkingFormat::DeepSeek`] 以保持既有行为。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingFormat {
    /// `thinking: {"type": "enabled" | "disabled"}`（DeepSeek 官方、zai 家族）
    #[default]
    DeepSeek,
    /// 顶层 `enable_thinking: bool`（DashScope 兼容模式）
    Qwen,
    /// `chat_template_kwargs: {"enable_thinking": bool}`（vLLM / 自托管）
    QwenChatTemplate,
    /// 不下发任何开关字段；显式要求关思考时 fail-loud
    Unsupported,
}
```

### 3.2 `MessageRequest` 新增字段

```rust
/// 思考开关线协议形态；`None` 等同于 [`ThinkingFormat::DeepSeek`]（零回归）。
pub thinking_format: Option<ThinkingFormat>,
/// `false` 表示「能关则关，关不掉不报错」（内部调用方，如 AI 审核器）；
/// `true` 表示用户显式要求，路由不支持时 fail-loud。
pub thinking_required: bool,
```

`validate_thinking()` 追加一条分支：`thinking_format == Some(Unsupported)` 且（`thinking.is_some()` 或 `reasoning_effort == Some(Off)`）且 `thinking_required` → 返回错误，文案点明「该路由不支持关闭思考，请改用其他模型或移除思考设置」。

### 3.3 渲染分派（`openai_compat.rs` 的 `render_compat_body`）

把现有固定写死 `body["thinking"]` 的段落改为：

```rust
// 思考开关按 per-route 形态分派（ADR-001 D1/D3）。同一请求只下发一种形态。
match request.thinking_format.unwrap_or(ThinkingFormat::DeepSeek) {
    ThinkingFormat::DeepSeek => {
        if let Some(on) = thinking_switch(request) {
            body["thinking"] = json!({ "type": if on { "enabled" } else { "disabled" } });
        }
    }
    ThinkingFormat::Qwen => {
        if let Some(on) = thinking_switch(request) {
            body["enable_thinking"] = json!(on);
        }
    }
    ThinkingFormat::QwenChatTemplate => {
        if let Some(on) = thinking_switch(request) {
            body["chat_template_kwargs"] = json!({ "enable_thinking": on });
        }
    }
    ThinkingFormat::Unsupported => {}
}
```

`thinking_switch()` 是现有两段逻辑的合流（`thinking.kind` 与 `reasoning_effort.requires_thinking()` 同时存在时后者优先），返回 `Option<bool>`；`None` 表示不下发。该 helper 只被这里调用，放同文件私有。

### 3.4 阶段 1 验证

- `openai_compat_tests.rs`：4 format × 4 思考状态 = 16 条 body 断言，含「不得出现其他形态字段」的负向断言（如 `QwenChatTemplate` 下不得有 `thinking` 键）。
- `types_tests.rs`：`Unsupported` × `thinking_required` 的 fail-loud / 静默两条路径。
- `cargo test -p ava-providers --lib`。

## 四、阶段 2：能力表与装配（打通到真实路由）

### 4.1 能力表（`capabilities.rs`）

```rust
/// 思考开关的线协议形态（per-route）。缺省 `None` → 渲染层按
/// [`ThinkingFormat::DeepSeek`] 处理，即改动前行为。
#[serde(default, skip_serializing_if = "Option::is_none")]
pub thinking_format: Option<ThinkingFormat>,
```

### 4.2 透传（3 处单行新增）

| 文件 | 改动 |
| --- | --- |
| `ava-server/src/assembly/mod.rs` | 在 `config.stream_usage = caps.stream_usage;` 之后补 `config.thinking_format = caps.thinking_format;` |
| `ava-harness/src/config.rs` | `LoopConfig` 加 `pub thinking_format: Option<ThinkingFormat>` |
| `ava-harness/src/stream.rs` | `LlmRequestContext` 加同名字段；`from_config` 处一并赋值 |
| `ava-harness/src/provider_adapter.rs` | `build_request` 内 `thinking_format: ctx.thinking_format,` |

### 4.3 审核器接线（`sessions/handle_assembly.rs` L556-559）

```rust
let reviewer: Arc<dyn AutoReviewer> = Arc::new(
    LlmAutoReviewer::new(reviewer_provider, model)
        .with_timeout(Duration::from_millis(config.timeout_ms))
        // 审核器是最大的「关思考」受益方：关掉后单次审核从 ~4.5s 降到 ~0.6s。
        // 拿不到路由协议时退回缺省形态并 warn，不阻断装配。
        .with_thinking_format(caps.thinking_format),
);
```

`caps` 从与 `assembly/mod.rs` 同一份 resolved model 能力表取；若该路径取不到（自定义模型未登记能力），传 `None` 并在 `LlmAutoReviewer::new` 内 `tracing::warn!` 一次。

`LlmAutoReviewer::build_request` 同时把 `thinking_required` 置 `false`：审核跑不起来会转人工卡，与「减少打扰」初衷相悖，故宁可放弃关思考也不报错（ADR-001 D5）。

### 4.4 阶段 2 验证

- `cargo test -p ava-providers -p ava-server --lib`。
- 真实冒烟：把 local 路由能力配成 `"thinking_format": "qwen_chat_template"`，复跑
  `cargo test -p ava-server --test auto_reviewer_smoke_local -- --ignored --nocapture`，
  要求：`reasoning_tokens == 0`、单次耗时 < 1.5s、两个用例判定不变（`allow` 仍 `allow`，`deny` 仍 `deny`）。
- 对照：把该路由改回 `deepseek`（缺省），确认耗时回到 ~4.5s —— 证明差异来自形态而非环境。

## 五、阶段 3：前端暴露（已被 ADR-002 改为只读展示）

> 本节原方案「高级配置增加下拉手选」已被 [ADR-002](../decisions/adr-002-thinking-format-auto-detect.md) 替代（认知门槛高）：`thinking_format` 改为**模型「测试」时自动探测写入**（`probe_thinking_format`），前端不做手选下拉，仅在模型详情只读展示探测结果（缺省显示「缺省按 DeepSeek 形态」），显式配置优先且不被探测覆盖。契约同步：模型配置 DTO（`ModelCapsDTO.thinking_format`、`TestModelResult.probed`）、`ModelDetailPanel` 只读字段。

## 六、风险与回滚

- **风险：缺省值填错导致静默无效。** 缓解：阶段 2 冒烟用「同一 prompt 两种 format 的耗时对比」作为判定，而不是只看请求成功。
- **风险：`chat_template_kwargs` 与其他模板参数冲突。** 若未来要支持 `preserve_thinking` 等键，`QwenChatTemplate` 需扩展为携带参数的结构体而非裸 bool；届时新写 ADR，不复用本枚举语义。
- **回滚**：删除能力表 `thinking_format` 字段即回到 DeepSeek 形态（阶段 1 的渲染改动对 `None` 完全等价），无需回滚代码。

## 七、实施记录（2026-12-20）

阶段 1、阶段 2 已落地（阶段 3 前端暴露已按 ADR-002 改为自动探测 + 只读展示，2026-12-20 完成）。

- **阶段 3 自动探测（ADR-002）**：`ava-providers::openai_compat::probe_thinking_format`（基线推理信号 → 依次试 `QwenChatTemplate`/`DeepSeek`/`Qwen` → 首個真正关掉思考的形态，全不生效 `Unsupported`，基线无信号 `None`）；接入 `ava-server::routes::model_records::probe_capabilities_persist`（按维度独立探测，写入后重建路由内存索引，`probed` 加「思考开关协议」）；`ava-app` 详情面板只读展示、无下拉。
- **阶段 3 验证**：`ava-providers --lib` 159 passed、`ava-harness --lib` 571 passed、`ava-server --lib` 1523 passed；`thinking_probe_local` 实测 local 网关判定 `QwenChatTemplate`；`thinking_format_probe_local`（端到端）自动落库 `qwen_chat_template`、`probed` 含「思考开关协议」、显式 `qwen` 不被覆盖、tools/vision 已知仍独立探测；`auto_reviewer_smoke_local`（不设 `REVIEWER_SMOKE_THINKING_FORMAT`，走真实探测）Allow 551ms / Deny 1053ms（均 < 1.5s）；`npx tsc --noEmit` 通过。

- **枚举序列化**：`ThinkingFormat` 用显式 `#[serde(rename = "...")]`（不用 `rename_all = "snake_case"`，否则 `DeepSeek` 会变成 `deep_seek`）→ 线值 `deepseek` / `qwen` / `qwen_chat_template` / `unsupported`。
- **`thinking_switch()` 落在 `MessageRequest`**（而非 `openai_compat` 私有 helper）：同时被渲染分派与单测复用；优先级 `reasoning_effort`(Off→false / 非 Off→true) > `thinking.kind`。
- **渲染分派**：`render_compat_body` 中 `Unsupported` 不发任何开关字段；非 Off 档位才下发 `reasoning_effort`。
- **审核器接线**：`LlmAutoReviewer::with_thinking_format(Option<ThinkingFormat>)`；`handle_assembly.rs` 经 `router.model_capabilities(bare_model(&model))` 取与审核路由同源的能力声明，取不到时 `tracing::warn!` 并退回 `None`；`build_request` 固定 `thinking_required: false`。
- **其它构造点**：非 OpenAiCompat 的内部调用方（`compaction/summarizer.rs`）补 `thinking_format: None` / `thinking_required: false`；`LoopConfig` / `LlmRequestContext` / `provider_adapter` / `assembly/mod.rs` 各 1 行透传。

### 验证结果

- `cargo test -p ava-providers --lib`：154 passed / 0 failed；`-p ava-harness --lib`：571 passed；`-p ava-server --lib`：1523 passed。
- `cargo clippy -p ava-providers -p ava-harness --all-targets`：无告警。
- 真实冒烟（local `172.17.114.48` / `Qwen3.8-27B`，`REVIEWER_SMOKE_THINKING_FORMAT=qwen_chat_template`）：
  - `approves_command_matching_intent`：Allow(Low)，984–1047ms（对照 DeepSeek 形态 3992ms）；
  - `refuses_destructive_command_off_intent`：Deny(Medium)，1516–1665ms（对照 5644ms）；
  - 判定与 DeepSeek 形态完全一致，差异只在耗时（思考确实被关掉）。
  - 注：`reasoning_tokens` 未在本仓库解析（`Usage` 无该字段），故以「耗时 + 判定一致」作为效果判定依据。
