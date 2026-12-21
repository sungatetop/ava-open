//! OpenAI Chat Completions 兼容实现。
//!
//! 适用于任何 OpenAI 兼容端点（Qwen / Ollama / vLLM / DashScope / xAI 等）。
//! 配置（base_url / api_key / model）全部显式传入，不从环境变量读取。

use async_trait::async_trait;
use futures_util::future::BoxFuture;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::Duration;

use crate::error::Result;
use crate::provider::{EventStream, Provider, ProviderKind};
use crate::sse::SseParser;
use crate::transport::{
    body_scale_tokens, first_byte_timeout, response_stream, retrying_stream, send_with_retry,
    transport_client, IdleTimeoutStream, RetryListener, DEFAULT_RETRY_POLICY, SEND_TIMEOUT,
};
use crate::types::{
    data_url_text, file_attachment_note, sanitize_for_request, ContentBlock, ContentBlockDelta,
    InputContentBlock, InputMessage, MessageRequest, MessageResponse,
    ResponseFormat, StreamEvent, Role, ThinkingConfig, ThinkingFormat, ThinkingKind,
    ToolResultContentBlock, Usage,
};
use crate::capabilities::ModelCapabilities;

/// 共享聊天配置的模块级再导出，供各 OpenAI 兼容供应商以
/// `crate::openai_compat::CompatConfig` 便捷引用。
pub use chat::CompatConfig;

/// 默认 base_url。
pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

/// OpenAI 兼容 chat/completions 请求构造（`OpenAiClient` 与共享聊天内核
/// [`chat`] 复用；重试闭包内为 'static 重建也走这里）。压缩影子请求
/// （`request.compaction`）附带 `x-ava-compact: 1` 归因头（对齐 dsh
/// `x-deepseek-harness-compact`）。
fn openai_chat_request(
    http: &reqwest::Client,
    base_url: &str,
    api_key: &Option<String>,
    compaction: bool,
) -> reqwest::RequestBuilder {
    let mut builder = http
        .post(format!("{}/chat/completions", base_url.trim_end_matches('/')))
        .header("content-type", "application/json");
    if let Some(key) = api_key {
        builder = builder.bearer_auth(key);
    }
    if compaction {
        builder = builder.header("x-ava-compact", "1");
    }
    builder
}

/// OpenAI 兼容 provider 配置（显式传入）。
#[derive(Debug, Clone)]
pub struct OpenAiConfig {
    pub base_url: String,
    pub api_key: Option<String>,
}

impl OpenAiConfig {
    /// 无鉴权的本地端点（如 Ollama）可省略 api_key。
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        Self { base_url: base_url.into(), api_key }
    }
}

/// OpenAI 兼容客户端（纯传输层：仅负责请求，不承载模型元数据/能力覆盖）。
///
/// 模型能力由数据层统一管理：`/models` 解析+推断后落盘到 `providers.models[].capabilities`，
/// 用户编辑直接修改落盘记录；本 client 只做 send / stream 与 `/models` 拉取。
pub struct OpenAiClient {
    http: reqwest::Client,
    config: OpenAiConfig,
}

impl OpenAiClient {
    pub fn new(config: OpenAiConfig) -> Self {
        Self {
            http: transport_client(),
            config,
        }
    }

    #[cfg(test)]
    pub(crate) fn chat_url_private_for_test(&self) -> String {
        format!("{}/chat/completions", self.config.base_url.trim_end_matches('/'))
    }

    fn build_request(&self, compaction: bool) -> reqwest::RequestBuilder {
        openai_chat_request(&self.http, &self.config.base_url, &self.config.api_key, compaction)
    }

    fn render_body(&self, request: &MessageRequest) -> Result<Value> {
        render_compat_body(request)
    }

    pub async fn send_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<MessageResponse> {
        let body = self.render_body(request)?;
        let compaction = request.compaction;
        let response = send_with_retry(
            &DEFAULT_RETRY_POLICY,
            || self.build_request(compaction).json(&body).timeout(SEND_TIMEOUT),
            crate::error::parse_json_error,
            on_retry,
        )
        .await?;
        let text = response.text().await?;
        parse_response(&request.model, &text)
    }

    pub async fn stream_message(
        &self,
        request: &MessageRequest,
        _on_retry: Option<RetryListener<'_>>,
    ) -> Result<EventStream> {
        let body = self.render_body(&request.with_streaming())?;
        self.retried_stream(body, request.model.clone(), request.compaction).await
    }

    /// 流式请求统一出口：首次尝试建立 + 流消费级整请求重试（对齐 dsh
    /// `llm/retry-started`）。首字节预算随请求体规模自适应——TTFT 随 prompt
    /// 规模线性增长，固定阈值会把慢预填充误判为挂死。
    ///
    /// `on_retry` 不进入流级重试闭包（闭包须 `'static`，借用监听器无法跨
    /// 重试尝试存活）；重试进度经 `StreamEvent::Retrying` 合成事件下发。
    async fn retried_stream(
        &self,
        body: Value,
        model: String,
        compaction: bool,
    ) -> Result<EventStream> {
        let ttft = first_byte_timeout(body_scale_tokens(&body));
        let http = self.http.clone();
        let base_url = self.config.base_url.clone();
        let api_key = self.config.api_key.clone();
        let make = move || {
            let body = body.clone();
            let (http, base_url, api_key, model) =
                (http.clone(), base_url.clone(), api_key.clone(), model.clone());
            Box::pin(async move {
                let response = send_with_retry(
                    &DEFAULT_RETRY_POLICY,
                    || openai_chat_request(&http, &base_url, &api_key, compaction).json(&body),
                    crate::error::parse_json_error,
                    None,
                )
                .await?;
                Ok(OpenAiSseStream::new(response, model, ttft))
            }) as BoxFuture<'static, Result<OpenAiSseStream>>
        };
        let make = make;
        let first = make().await?;
        Ok(retrying_stream(first, make))
    }

    /// 通过 `GET /models` 探测模型能力（对齐 48/v1 等网关返回的
    /// `model_type` / `modality_tags` / `support_tool_calling` 字段）。
    ///
    /// 返回 `Some(caps)` 当接口可用且能解析出能力；接口不可用（404/无该字段）
    /// 时返回 `None`，调用方回退到静态推断。这是对静态启发式的**补充**，
    /// 不改变"静态为主"的设计。
    pub async fn fetch_model_capabilities(&self, model: &str) -> Option<ModelCapabilities> {
        let url = format!("{}/models", self.config.base_url.trim_end_matches('/'));
        let mut builder = self.http.get(&url).timeout(SEND_TIMEOUT);
        if let Some(key) = &self.config.api_key {
            builder = builder.bearer_auth(key);
        }
        let resp = builder.send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let body: Value = resp.json().await.ok()?;
        let data = body.get("data")?.as_array()?;
        // 精确匹配模型 id；部分网关（如 48/v1）模型 id 带 `provider/` 前缀，
        // 用后缀匹配兼容。
        let entry = data.iter().find(|m| {
            let id = m.get("id").and_then(Value::as_str).unwrap_or("");
            id == model || id.ends_with(&format!("/{model}")) || model.ends_with(&format!("/{id}"))
        })?;
        Some(crate::capabilities::parse_remote_model_entry(model, entry).1)
    }

    /// 从 `GET /models` 拉取模型列表，并分类每个模型的类型（聊天/嵌入/排序/其他）
    /// 与能力。用于"从供应商接口拉取模型"交互。
    ///
    /// 返回 `(model_id, 统一 crate::capabilities::ModelKind, ModelCapabilities)` 元组列表。
    /// 接口不可用时返回空列表。
    pub async fn list_models(
        &self,
    ) -> Vec<(String, crate::capabilities::ModelKind, ModelCapabilities)> {
        let url = format!("{}/models", self.config.base_url.trim_end_matches('/'));
        let mut builder = self.http.get(&url).timeout(SEND_TIMEOUT);
        if let Some(key) = &self.config.api_key {
            builder = builder.bearer_auth(key);
        }
        let Ok(resp) = builder.send().await else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let Ok(body) = resp.json::<Value>().await else {
            return Vec::new();
        };
        let Some(data) = body.get("data").and_then(Value::as_array) else {
            return Vec::new();
        };
        data.iter()
            .filter_map(|m| {
                let id = m.get("id").and_then(Value::as_str)?.to_string();
                // kind/cap 推理统一收敛在 capabilities 层，Provider 自身不再做品类判断。
                let (kind, caps) = crate::capabilities::parse_remote_model_entry(&id, m);
                Some((id, kind, caps))
            })
            .collect()
    }
}

#[async_trait]
impl Provider for OpenAiClient {
    async fn send_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<MessageResponse> {
        self.send_message(request, on_retry).await
    }

    async fn stream_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<EventStream> {
        self.stream_message(request, on_retry).await
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompatible
    }

    async fn fetch_capabilities(&self, model: &str) -> Option<ModelCapabilities> {
        self.fetch_model_capabilities(model).await
    }
}

/// 渲染 OpenAI 兼容请求体。供 `OpenAiClient`（用户自定义入口）与共享聊天内核
/// `chat::send` / `chat::stream`（aliyun / minimax / kimi / deepseek / zhipu）复用。
fn render_compat_body(request: &MessageRequest) -> Result<Value> {
    // 思考配置 fail-loud 校验（对齐 dsh UNSUPPORTED_REASONING_EFFORT 契约）。
    request.validate_thinking().map_err(crate::error::ApiError::InvalidConfig)?;
    let mut body = json!({
        "model": request.bare_model(),
        "messages": render_messages(&request.messages, request.system.as_deref()),
        "stream": request.stream,
    });
    // 输出上限：0 = 未配置，字段省略（发 0 会被网关解读为「请求 0 输出 token」，
    // 直接 400——实测 "you requested 0 output tokens"）；省略时由供应商取默认。
    if request.max_tokens > 0 {
        body["max_tokens"] = json!(request.max_tokens);
    }
    // 流式请求要求服务端回传 usage chunk（OpenAI 兼容约定：不传则流式结尾无 usage，
    // 引擎拿不到 prompt 侧 token，无法驱动上下文占用快照与 autocompact 阈值判断）。
    // per-route 开关（`stream_usage`，对齐 dsh streamOptions.includeUsage）：
    // 部分网关不认该字段会 400，按路由关闭。
    if request.stream && request.stream_usage {
        body["stream_options"] = json!({ "include_usage": true });
    }
    if let Some(tools) = &request.tools {
        // OpenAI 兼容格式：每个工具需包裹为 {"type":"function","function":{...}}，
        // 且 schema 字段名为 parameters（而非 input_schema）。
        let wrapped: Vec<Value> = tools
            .iter()
            .map(|t| {
                let mut function = json!(t);
                if let Some(schema) = function.get("input_schema").cloned() {
                    function["parameters"] = schema;
                    if let Some(obj) = function.as_object_mut() {
                        obj.remove("input_schema");
                    }
                }
                json!({ "type": "function", "function": function })
            })
            .collect();
        body["tools"] = json!(wrapped);
    }
    if let Some(tool_choice) = &request.tool_choice {
        body["tool_choice"] = json!(tool_choice);
    }
    if let Some(temp) = request.temperature {
        body["temperature"] = json!(temp);
    }
    // 核采样：与 temperature 同属模型级采样配置，未配置不下发（不覆盖网关默认）。
    // top_k 不走 OpenAI 兼容线协议（官方无该字段，严格网关会 400）。
    if let Some(top_p) = request.top_p {
        body["top_p"] = json!(top_p);
    }
    // 思考模式开关：按 per-route 线协议形态分派（ADR-001 D1/D3）。
    // 同一请求只下发一种形态——严格网关（OpenAI 官方、火山 Ark）对未知字段 400。
    // 形态决定「字段长什么样」，`thinking_switch()` 决定「开还是关 / 发不发」。
    let thinking_format = request.thinking_format.unwrap_or(ThinkingFormat::DeepSeek);
    if thinking_format != ThinkingFormat::Unsupported {
        if let Some(on) = request.thinking_switch() {
            match thinking_format {
                ThinkingFormat::DeepSeek => {
                    body["thinking"] =
                        json!({ "type": if on { "enabled" } else { "disabled" } });
                }
                ThinkingFormat::Qwen => body["enable_thinking"] = json!(on),
                ThinkingFormat::QwenChatTemplate => {
                    body["chat_template_kwargs"] = json!({ "enable_thinking": on });
                }
                ThinkingFormat::Unsupported => {}
            }
        }
    }
    // 思考强度：仅非 Off 档位下发 `reasoning_effort`（Off 已由上段驱动为关思考）。
    if let Some(effort) = request.reasoning_effort.filter(|e| e.requires_thinking()) {
        // 对齐 dsh dispatch / OpenRouter 归一层：查 per-model 声明取线协议
        // 拼写（如 Qwen3.8 的 xhigh），枚举名 ≠ 线协议值。
        let wire = request.reasoning_efforts.as_ref().and_then(|m| m.get(&effort));
        match wire {
            Some(w) => body["reasoning_effort"] = json!(w),
            // 有声明但档位未覆盖 → fail-loud（对齐 dsh UNSUPPORTED_REASONING_EFFORT），
            // 绝不静默降档或原样透传非法档位。
            None if request.reasoning_efforts.is_some() => {
                return Err(crate::error::ApiError::InvalidConfig(format!(
                    "模型未声明 reasoning_effort={} 档位（reasoning_efforts 未覆盖）",
                    effort.as_str()
                )));
            }
            // 无声明：枚举名即线协议值（官方 API 命名一致的默认行为）。
            None => body["reasoning_effort"] = json!(effort.as_str()),
        }
    }
    // 输出格式约束（对齐 OpenAI `response_format`：json_object / json_schema）。
    if let Some(fmt) = &request.response_format {
        body["response_format"] = match fmt {
            ResponseFormat::JsonObject => json!({ "type": "json_object" }),
            ResponseFormat::JsonSchema { schema } => json!({
                "type": "json_schema",
                "json_schema": { "name": "response", "schema": schema, "strict": true },
            }),
        };
    }
    Ok(body)
}

/// 把内部消息转为 OpenAI 线协议消息数组。
fn render_messages(messages: &[InputMessage], system: Option<&str>) -> Vec<Value> {
    // 请求侧净化：剔除历史中畸形的 tool 调用与孤儿结果（落盘保持原样）。
    let messages = sanitize_for_request(messages);
    let mut out = Vec::new();
    if let Some(system) = system {
        out.push(json!({ "role": "system", "content": system }));
    }
    for m in &messages {
        let role = match m.role {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::System => "system",
            Role::Tool => "tool",
        };
        // 工具结果块：OpenAI 用独立的 tool role 消息（带 tool_call_id）。
        let has_tool_results = m
            .content
            .iter()
            .any(|b| matches!(b, InputContentBlock::ToolResult(_)));
        if has_tool_results {
            for block in &m.content {
                if let InputContentBlock::ToolResult(ToolResultContentBlock {
                    tool_use_id,
                    content,
                    images,
                    is_error,
                }) = block
                {
                    // 错误结果用 JSON 标记；严格服务器（DeepSeek）拒绝非标准字段，
                    // 因此不发送 is_error，改放进 content。
                    let mut body: Value = if *is_error {
                        json!(format!(
                            "{{\"error\": \"tool call not executed\", \"detail\": {}}}",
                            json!(content)
                        ))
                    } else {
                        json!(content)
                    };
                    // 附带图片：OpenAI tool result 的 content 支持多 part 数组
                    // `[{type:"text"},{type:"image_url"}]`，供多模态模型查看截图。
                    if !images.is_empty() {
                        let mut parts: Vec<Value> = Vec::new();
                        if !content.is_empty() {
                            parts.push(json!({ "type": "text", "text": content }));
                        }
                        for url in images {
                            parts.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                        }
                        body = json!(parts);
                    }
                    out.push(json!({
                        "role": "tool",
                        "tool_call_id": tool_use_id,
                        "content": body,
                    }));
                }
            }
            continue;
        }
        // 文本块（OpenAI 用对象形式，DeepSeek 等严格服务器要求）。
        // 注意：thinking 不放进 content 块——OpenAI 兼容协议（DeepSeek 等）拒绝
        // `{"type":"thinking"}` 作为 content 块，thinking 必须走 assistant 消息顶层的
        // `reasoning_content` 字段（见下方 msg["reasoning_content"]）。
        let text_blocks: Vec<Value> = m
            .content
            .iter()
            .filter_map(|block| match block {
                InputContentBlock::Text { text } => Some(json!({ "type": "text", "text": text })),
                // 图片附件：OpenAI 标准 image_url part。
                InputContentBlock::Image { image_url } => {
                    Some(json!({ "type": "image_url", "image_url": { "url": image_url } }))
                }
                // 文件附件：chat completions 协议无 `file` content part（严格
                // 服务器直接 400 拒绝），不发送 file part——text/* data URL
                // （旧会话内联形态）内联为 text part；file:// 引用等其余形态
                // 渲染为「附件名 + 路径」注记，由模型自行决定如何获取内容。
                InputContentBlock::File { name, file_data } => {
                    let body = match data_url_text(file_data) {
                        Some(text) => format!("<file name=\"{name}\">\n{text}\n</file>"),
                        None => file_attachment_note(name, file_data),
                    };
                    Some(json!({ "type": "text", "text": body }))
                }
                _ => None,
            })
            .collect();
        // OpenAI 工具调用字段：assistant 消息含 ToolUse 块时生成标准 tool_calls 数组，
        // 并把 ToolUse 从 content 移除（OpenAI 线协议要求 tool_calls 是独立字段）。
        let tool_calls: Vec<Value> = m
            .content
            .iter()
            .filter_map(|block| match block {
                InputContentBlock::ToolUse { id, name, input } => Some(json!({
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": input.to_string(),
                    }
                })),
                _ => None,
            })
            .collect();
        // 思考内容：作为 assistant 消息顶层 reasoning_content 字段（对齐 DeepSeek/GLM/Kimi 等）。
        let thinking: Option<String> = m.content.iter().find_map(|b| match b {
            InputContentBlock::Thinking { thinking } => Some(thinking.clone()),
            _ => None,
        });
        let mut msg = json!({ "role": role, "content": text_blocks });
        if !tool_calls.is_empty() {
            msg["tool_calls"] = Value::Array(tool_calls);
        }
        if let Some(t) = thinking {
            if !t.is_empty() {
                msg["reasoning_content"] = json!(t);
            }
        }
        out.push(msg);
    }
    out
}

fn parse_response(model: &str, body: &str) -> Result<MessageResponse> {    let value: Value = serde_json::from_str(body)?;
    let mut content = Vec::new();
    if let Some(choices) = value.get("choices").and_then(Value::as_array) {
        if let Some(choice) = choices.first() {
            if let Some(message) = choice.get("message") {
                // 思考内容：OpenAI 兼容模型用顶层 reasoning_content（DeepSeek/GLM/Kimi），
                // 部分模型（如 Qwen3.5-122B）用 reasoning，两者兼容。
                let thinking = message
                    .get("reasoning_content")
                    .and_then(Value::as_str)
                    .or_else(|| message.get("reasoning").and_then(Value::as_str));
                if let Some(thinking) = thinking {
                    if !thinking.is_empty() {
                        content.push(ContentBlock::Thinking { thinking: thinking.to_string() });
                    }
                }
                if let Some(text) = message.get("content").and_then(Value::as_str) {
                    content.push(ContentBlock::Text { text: text.to_string() });
                }
                if let Some(tool_calls) = message.get("tool_calls").and_then(Value::as_array) {
                    for tc in tool_calls {
                        let id = tc.get("id").and_then(Value::as_str).unwrap_or_default();
                        let function = tc.get("function").unwrap_or(&Value::Null);
                        let name = function
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let args = function
                            .get("arguments")
                            .and_then(Value::as_str)
                            .and_then(|s| serde_json::from_str(s).ok())
                            .unwrap_or(Value::Null);
                        content.push(ContentBlock::ToolUse {
                            id: id.to_string(),
                            name: name.to_string(),
                            input: args,
                        });
                    }
                }
            }
        }
    }

    let usage = value
        .get("usage")
        .map(|u| {
            let prompt = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
            // OpenAI 用 prompt_tokens_details.cached_tokens；DeepSeek 用顶层
            // prompt_cache_hit_tokens / prompt_cache_miss_tokens。两者取其一。
            let cached = u
                .pointer("/prompt_tokens_details/cached_tokens")
                .or_else(|| u.get("prompt_cache_hit_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            Usage {
                // prompt_tokens 已含缓存部分，减去才是新鲜输入
                input_tokens: prompt.saturating_sub(cached),
                output_tokens: u
                    .get("completion_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32,
                cache_read: cached,
                cache_write: 0,
            }
        })
        .unwrap_or_default();

    Ok(MessageResponse {
        model: model.to_string(),
        content,
        usage,
        stop_reason: value
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        request_id: value
            .get("id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    })
}

/// OpenAI 兼容流式响应包装。
///
/// 由于 OpenAI 流式把工具调用拆成多个增量（delta.tool_calls[].function.arguments 片段），
/// 这里跨事件累积，在工具调用完成时发出完整的 `ContentBlockStart { ToolUse }`。
struct OpenAiSseStream {
    bytes: IdleTimeoutStream,
    parser: SseParser,
    buffer: std::collections::VecDeque<StreamEvent>,
    done: bool,
    /// 正在累积的工具调用（index → 片段）。
    tool_calls: std::collections::BTreeMap<usize, (String, String, String)>,
    /// 累积的文本增量（用于流结束时从文本恢复工具调用）。
    text: String,
}

impl OpenAiSseStream {
    fn new(response: reqwest::Response, _model: String, first_byte: Duration) -> Self {
        let bytes = response_stream(response, first_byte);
        Self {
            bytes,
            parser: SseParser::new(),
            buffer: std::collections::VecDeque::new(),
            done: false,
            tool_calls: std::collections::BTreeMap::new(),
            text: String::new(),
        }
    }

    /// 翻译一个 SSE 事件（累积工具调用增量）。
    fn translate(&mut self, event: &crate::sse::SseEvent) {
        if event.data.trim() == "[DONE]" {
            self.buffer.push_back(StreamEvent::MessageStop);
            return;
        }
        let value: Value = serde_json::from_str(&event.data).unwrap_or(Value::Null);
        // 流式结尾的 usage chunk（choices 为空，仅含 usage）；中间 delta chunk 的
        // usage 为 null，须过滤避免零用量事件覆盖后续真实用量（与 dashscope 同源）。
        if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
            let prompt = usage.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
            // OpenAI 用 prompt_tokens_details.cached_tokens；DeepSeek 用顶层
            // prompt_cache_hit_tokens / prompt_cache_miss_tokens。两者取其一。
            let cached = usage
                .pointer("/prompt_tokens_details/cached_tokens")
                .or_else(|| usage.get("prompt_cache_hit_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let parsed = Usage {
                input_tokens: prompt.saturating_sub(cached),
                output_tokens: usage
                    .get("completion_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32,
                cache_read: cached,
                cache_write: 0,
            };
            self.buffer.push_back(StreamEvent::MessageDelta {
                usage: Some(parsed),
                stop_reason: None,
            });
        }
        let choice = value.pointer("/choices/0");
        let finish_reason = choice
            .and_then(|c| c.get("finish_reason").and_then(Value::as_str))
            .unwrap_or("");
        let stop_reason = choice
            .and_then(|c| c.get("finish_reason").and_then(Value::as_str))
            .map(|s| match s {
                "length" => "max_tokens".to_string(),
                other => other.to_string(),
            });
        let delta = choice.and_then(|c| c.get("delta")).unwrap_or(&Value::Null);

        // 思考增量：OpenAI 兼容模型用 delta.reasoning_content（DeepSeek/GLM/Kimi），
        // 部分模型（如 Qwen3.5-122B）用 delta.reasoning，两者兼容。
        let thinking = delta
            .get("reasoning_content")
            .and_then(Value::as_str)
            .or_else(|| delta.get("reasoning").and_then(Value::as_str))
            .unwrap_or("");
        if !thinking.is_empty() {
            self.buffer.push_back(StreamEvent::ContentBlockDelta {
                index: 0,
                delta: ContentBlockDelta::ThinkingDelta { thinking: thinking.to_string() },
            });
        }

        // 文本增量：先累积，流结束时若发现文本形式的工具调用可整体恢复。
        let text = delta.get("content").and_then(Value::as_str).unwrap_or("");
        if !text.is_empty() {
            self.text.push_str(text);
            self.buffer.push_back(StreamEvent::ContentBlockDelta {
                index: 0,
                delta: ContentBlockDelta::TextDelta { text: text.to_string() },
            });
        }

        // 工具调用增量：累积 name/arguments 片段。
        if let Some(arr) = delta.get("tool_calls").and_then(Value::as_array) {
            for tc in arr {
                let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let entry = self.tool_calls.entry(idx).or_insert_with(|| (String::new(), String::new(), String::new()));
                if let Some(id) = tc.get("id").and_then(Value::as_str) {
                    entry.0 = id.to_string();
                }
                if let Some(fn_obj) = tc.get("function") {
                    if let Some(name) = fn_obj.get("name").and_then(Value::as_str) {
                        entry.1 = name.to_string();
                    }
                    if let Some(args) = fn_obj.get("arguments").and_then(Value::as_str) {
                        entry.2.push_str(args);
                    }
                }
            }
        }

        // 工具调用结束 → 发出完整 ToolUse。
        if finish_reason == "tool_calls" && !self.tool_calls.is_empty() {
            let calls: Vec<StreamEvent> = self
                .tool_calls
                .iter()
                .map(|(idx, (id, name, args))| {
                    let input = serde_json::from_str(args).unwrap_or(Value::Null);
                    StreamEvent::ContentBlockStart {
                        index: *idx,
                        block: ContentBlock::ToolUse {
                            id: id.clone(),
                            name: name.clone(),
                            input,
                        },
                    }
                })
                .collect();
            self.buffer.extend(calls);
            self.tool_calls.clear();
            self.buffer.push_back(StreamEvent::MessageDelta {
                usage: None,
                stop_reason: Some("tool_calls".to_string()),
            });
            // 不提前发 MessageStop：收尾 usage chunk 在 finish_reason chunk 之后、[DONE]
            // 之前到达，提前终止会让 adapter 在 usage 到达前 finalize（用量全 0）并丢弃
            // 后续事件。MessageStop 统一由 [DONE] 触发，保证 usage 先于终止入队。
        } else if !finish_reason.is_empty() {
            // 非工具调用结束 → 携带 stop_reason 的 delta（用于 max_output_tokens 检测等）。
            // 若文本里嵌入了文本形式的工具调用（Qwen 等模型的长链退化），先尝试恢复。
            self.try_salvage_text_tool_calls();
            self.buffer.push_back(StreamEvent::MessageDelta {
                usage: None,
                stop_reason,
            });
        }
    }

    /// 从累积文本中恢复被模型以文本形式输出的工具调用。仅当没有结构化 tool_calls 且文本含
    /// `<function=NAME><parameter=KEY>VAL</parameter>…</function>` 形式时触发。
    fn try_salvage_text_tool_calls(&mut self) {
        if !self.tool_calls.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.text);
        let mut salvaged = Vec::new();
        let func_re = crate::salvage::FUNCTION_BLOCK_RE.clone();
        for fm in func_re.captures_iter(&text) {
            let name = fm.name("name").map(|m| m.as_str().trim().to_string()).unwrap_or_default();
            let body = fm.name("body").map(|m| m.as_str().to_string()).unwrap_or_default();
            let param_re = crate::salvage::PARAM_BLOCK_RE.clone();
            let mut args = serde_json::Map::new();
            for pm in param_re.captures_iter(&body) {
                let key = pm.name("key").map(|m| m.as_str().trim().to_string()).unwrap_or_default();
                let raw = pm.name("val").map(|m| m.as_str().to_string()).unwrap_or_default();
                args.insert(key, crate::salvage::coerce_param(raw));
            }
            if !name.is_empty() {
                salvaged.push(ContentBlock::ToolUse {
                    id: format!("call_salvaged_{}", salvaged.len()),
                    name,
                    input: serde_json::Value::Object(args),
                });
            }
        }
        if salvaged.is_empty() {
            return;
        }
        // 清除已发出的文本增量，改为发出结构化 ToolUse。
        self.buffer.retain(|ev| !matches!(ev, StreamEvent::ContentBlockDelta { .. }));
        for (i, block) in salvaged.into_iter().enumerate() {
            self.buffer.push_back(StreamEvent::ContentBlockStart { index: i, block });
        }
    }
}

impl futures_util::Stream for OpenAiSseStream {
    type Item = Result<StreamEvent>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        loop {
            if let Some(event) = self.buffer.pop_front() {
                return std::task::Poll::Ready(Some(Ok(event)));
            }
            if self.done {
                return std::task::Poll::Ready(None);
            }
            match self.bytes.poll_next_unpin(cx) {
                std::task::Poll::Ready(Some(Ok(chunk))) => {
                    match self.parser.push(&chunk) {
                        Ok(events) => {
                            for event in events {
                                self.translate(&event);
                            }
                        }
                        Err(e) => return std::task::Poll::Ready(Some(Err(e))),
                    }
                }
                std::task::Poll::Ready(Some(Err(e))) => {
                    return std::task::Poll::Ready(Some(Err(e)));
                }
                std::task::Poll::Ready(None) => {
                    self.done = true;
                    match self.parser.finish() {
                        Ok(events) => {
                            for event in events {
                                self.translate(&event);
                            }
                        }
                        Err(e) => return std::task::Poll::Ready(Some(Err(e))),
                    }
                }
                std::task::Poll::Pending => return std::task::Poll::Pending,
            }
        }
    }
}

// 注：流式工具调用翻译已内联到 `OpenAiSseStream::translate`（跨事件累积）。
// Provider 层自身不再保留细分 ModelKind 或能力推理函数；`/models` 条目解析统一走
// `crate::capabilities::parse_remote_model_entry`。

// ===================================================================================
// 共享聊天内核（P2）：供 aliyun / minimax / kimi / deepseek / zhipu 等 openai 兼容
// 供应商模块复用同一份 send / stream 逻辑，避免复制多份相同实现。
// ===================================================================================

/// 共享聊天内核：仅 base_url / api_key，模型名随请求传入。
pub mod chat {
    use super::*;

    /// openai 兼容聊天配置。
    #[derive(Debug, Clone)]
    pub struct CompatConfig {
        pub base_url: String,
        pub api_key: Option<String>,
        /// 复用的传输层客户端（连接池；`reqwest::Client` 内部为 Arc，Clone 廉价）。
        pub http: reqwest::Client,
    }

    impl CompatConfig {
        /// 从原始 base_url + 可选 api_key 构造聊天配置。
        pub fn from_chat(base_url: &str, api_key: Option<&String>) -> Self {
            Self {
                base_url: base_url.to_string(),
                api_key: api_key.cloned(),
                http: transport_client(),
            }
        }

        /// 直接构造。
        pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
            Self {
                base_url: base_url.into(),
                api_key,
                http: transport_client(),
            }
        }
    }

    fn build_request(
        http: &reqwest::Client,
        cfg: &CompatConfig,
        compaction: bool,
    ) -> reqwest::RequestBuilder {
        let mut builder = http
            .post(format!("{}/chat/completions", cfg.base_url.trim_end_matches('/')))
            .header("content-type", "application/json");
        if let Some(key) = &cfg.api_key {
            builder = builder.bearer_auth(key);
        }
        if compaction {
            builder = builder.header("x-ava-compact", "1");
        }
        builder
    }

    /// 普通聊天：复用 openai 兼容内核。
    pub async fn send(
        cfg: &CompatConfig,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> crate::Result<MessageResponse> {
        let body = render_compat_body(request)?;
        let compaction = request.compaction;
        let response = send_with_retry(
            &DEFAULT_RETRY_POLICY,
            || build_request(&cfg.http, cfg, compaction).json(&body).timeout(SEND_TIMEOUT),
            crate::error::parse_json_error,
            on_retry,
        )
        .await?;
        let text = response.text().await?;
        parse_response(&request.model, &text)
    }

    /// 流式聊天：复用 openai 兼容内核（流消费级整请求重试，对齐
    /// `OpenAiClient::retried_stream`）。
    pub async fn stream(
        cfg: &CompatConfig,
        request: &MessageRequest,
        _on_retry: Option<RetryListener<'_>>,
    ) -> crate::Result<EventStream> {
        let body = render_compat_body(&request.with_streaming())?;
        let ttft = first_byte_timeout(body_scale_tokens(&body));
        let http = cfg.http.clone();
        let base_url = cfg.base_url.clone();
        let api_key = cfg.api_key.clone();
        let model = request.model.clone();
        let compaction = request.compaction;
        let make = move || {
            let body = body.clone();
            let (http, base_url, api_key, model) =
                (http.clone(), base_url.clone(), api_key.clone(), model.clone());
            Box::pin(async move {
                let response = send_with_retry(
                    &DEFAULT_RETRY_POLICY,
                    || openai_chat_request(&http, &base_url, &api_key, compaction).json(&body),
                    crate::error::parse_json_error,
                    None,
                )
                .await?;
                Ok(OpenAiSseStream::new(response, model, ttft))
            }) as BoxFuture<'static, Result<OpenAiSseStream>>
        };
        let make = make;
        let first = make().await?;
        Ok(retrying_stream(first, make))
    }
}

// ===================================================================================
// OpenAiModelSource（用户自定义 openai 兼容入口）：标准 /models + 创作兜底。
// ===================================================================================

use crate::models::{build_entry, derive_kind, ModelEntry};
use crate::provider::ModelListProvider;

/// 拉取标准 `GET {base}/models` 并归一化为统一 `Vec<ModelEntry>`（一行一模型）。
///
/// 供 openai_compat / kimi / deepseek / zhipu 复用。**不做任何创作兜底**：
/// 接口返回什么就是什么，创作模型缺失时前端显示空态，而非注入内置模型。
pub async fn list_standard_models(
    id: &str,
    base_url: &str,
    api_key: Option<&str>,
) -> Vec<ModelEntry> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut req = reqwest::Client::new().get(&url);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    let Ok(resp) = req.send().await else { return Vec::new(); };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(json) = resp.json::<Value>().await else { return Vec::new(); };
    let arr = json["data"]
        .as_array()
        .or_else(|| json.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for entry in arr {
        let mid = match entry["id"].as_str().or(entry["model"].as_str()) {
            Some(m) => m.to_string(),
            None => continue,
        };
        let name_raw = entry["name"].as_str().unwrap_or("");
        let name = if name_raw.is_empty() { &mid } else { name_raw };
        let kind = derive_kind(&mid, &entry);
        out.push(build_entry(
            id,
            &mid,
            name,
            kind,
            &entry,
            entry["description"].as_str().map(String::from),
        ));
    }
    out
}

// ===================================================================================
// 能力探测（P2-④）：测试请求顺带的 tools / vision 最小探针。
// ===================================================================================

/// 1×1 透明 PNG（data URL，视觉输入探针用）。
const PROBE_PNG_DATA_URL: &str =
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

/// 测试请求顺带的能力探测：tools / vision 各发一个最小 chat 请求，返回
/// `(tools_ok, vision_ok)`；`None` = 请求层失败（网络/超时，无法判定）。
///
/// 仅 **2xx 视为支持**：调用方只采信正例落库，失败不写 false——各网关对
/// `tools` / 图像块的兼容性差异太大（未知字段 400、图像降级、鉴权互质），
/// 把失败误标为「不支持」比不标更糟。已确认支持的维度由调用方跳过，不重复探测。
///
/// `sampling` 为模型记录里的采样配置：部分模型对取值有硬约束（Kimi 3.1 要求
/// `temperature=1`），探测请求必须沿用同一配置，否则探测本身先被拒绝、
/// 能力永远探测不到。
pub async fn probe_capabilities(
    base_url: &str,
    api_key: &str,
    model: &str,
    sampling: Option<&crate::capabilities::SamplingParams>,
) -> (Option<bool>, Option<bool>) {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let mut tools_body = json!({
        "model": model,
        "messages": [{ "role": "user", "content": "ping" }],
        "tools": [{
            "type": "function",
            "function": {
                "name": "noop",
                "description": "no-op",
                "parameters": { "type": "object", "properties": {} },
            },
        }],
        "tool_choice": "auto",
        "max_tokens": 1,
    });
    let mut vision_body = json!({
        "model": model,
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": "ping" },
                { "type": "image_url", "image_url": { "url": PROBE_PNG_DATA_URL } },
            ],
        }],
        "max_tokens": 1,
    });
    if let Some(s) = sampling {
        for body in [&mut tools_body, &mut vision_body] {
            if let Some(temp) = s.temperature {
                body["temperature"] = json!(temp);
            }
            if let Some(top_p) = s.top_p {
                body["top_p"] = json!(top_p);
            }
        }
    }
    let tools_ok = probe_once(&url, api_key, &tools_body).await;
    let vision_ok = probe_once(&url, api_key, &vision_body).await;
    (tools_ok, vision_ok)
}

/// 发一个最小 chat 请求，`Some(2xx)` 判定；连接失败回 `None`。
async fn probe_once(url: &str, api_key: &str, body: &Value) -> Option<bool> {
    let resp = reqwest::Client::new()
        .post(url)
        .bearer_auth(api_key)
        .json(body)
        .send()
        .await
        .ok()?;
    Some(resp.status().is_success())
}

// ===================================================================================
// 思考开关形态探测（ADR-002）：模型「测试」时实测哪种线协议形态能真正关掉思考。
// ===================================================================================

/// 探测请求的输出预算：必须足够模型产出思考 token，否则无法观察 reasoning 信号
/// （不能复用 `probe_capabilities` 的 `max_tokens: 1`）。
const THINKING_PROBE_MAX_TOKENS: u32 = 128;
/// 单个探测请求的超时（基线 + 3 候选，最坏 4 × 15s，受测试链路整体超时兜底）。
const THINKING_PROBE_TIMEOUT: Duration = Duration::from_secs(15);
/// 基线探测 prompt：简单算术题，思考模型会先输出 reasoning 再给答案。
const THINKING_PROBE_PROMPT: &str = "What is 17*23? Reply with the number only.";
/// 候选形态顺序（ADR-002 D2）：实测 vLLM 只认 `QwenChatTemplate`，优先尝试。
const THINKING_PROBE_CANDIDATES: [ThinkingFormat; 3] = [
    ThinkingFormat::QwenChatTemplate,
    ThinkingFormat::DeepSeek,
    ThinkingFormat::Qwen,
];

/// 一次响应的思考观测信号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThinkingSignal {
    /// 模型在思考（`reasoning_tokens > 0` 或 `message.reasoning` 非空）。
    Thinking,
    /// 未观测到思考（关思考生效，或模型本身不思考）。
    Idle,
}

/// 从原始 chat completion JSON 提取思考信号（ADR-002 D2）。
///
/// 判定：`usage.completion_tokens_details.reasoning_tokens > 0` 或
/// `choices[0].message.reasoning` / `reasoning_content` 非空 → [`ThinkingSignal::Thinking`]；
/// 否则 [`ThinkingSignal::Idle`]。响应既无 `choices` 也无 `usage` 时视为不可判定（`None`）。
fn parse_thinking_signal(v: &Value) -> Option<ThinkingSignal> {
    let choices = v.get("choices").and_then(Value::as_array);
    let first = choices.and_then(|c| c.first());
    if first.is_none() && v.get("usage").is_none() {
        return None;
    }
    let reasoning_tokens = v
        .pointer("/usage/completion_tokens_details/reasoning_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reasoning_text_nonempty = first
        .and_then(|c| {
            c.pointer("/message/reasoning")
                .or_else(|| c.pointer("/message/reasoning_content"))
        })
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if reasoning_tokens > 0 || reasoning_text_nonempty {
        Some(ThinkingSignal::Thinking)
    } else {
        Some(ThinkingSignal::Idle)
    }
}

/// 构造一个探测请求体；`format = None` 为基线（不下发任何开关）。
fn thinking_probe_body(
    model: &str,
    sampling: Option<&crate::capabilities::SamplingParams>,
    format: Option<ThinkingFormat>,
) -> Value {
    // 基线（`format = None`）：不带任何思考开关字段，观察默认是否思考；
    // 候选形态：带「关思考」语义，走与线上完全一致的渲染路径。
    let req = MessageRequest {
        model: model.to_string(),
        max_tokens: THINKING_PROBE_MAX_TOKENS,
        messages: vec![InputMessage::user_text(THINKING_PROBE_PROMPT)],
        temperature: sampling.and_then(|s| s.temperature),
        top_p: sampling.and_then(|s| s.top_p),
        thinking_format: format,
        thinking: format.map(|_| ThinkingConfig {
            kind: ThinkingKind::Disabled,
        }),
        ..Default::default()
    };
    // `render_compat_body` 只在失败时返回 Err（format 已显式给出且非 Unsupported，不会触发），
    // 仍兜底回一个带 model/messages 的最小体，避免 panic。
    render_compat_body(&req).unwrap_or_else(|_| {
        json!({
            "model": model,
            "messages": [{ "role": "user", "content": THINKING_PROBE_PROMPT }],
            "stream": false,
        })
    })
}

/// 发一次探测请求并提取思考信号；请求层失败（非 2xx / 超时 / 非 JSON）回 `None`。
async fn probe_thinking_once(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    body: &Value,
) -> Option<ThinkingSignal> {
    let resp = client
        .post(url)
        .bearer_auth(api_key)
        .json(body)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let raw: Value = resp.json().await.ok()?;
    parse_thinking_signal(&raw)
}

/// 自动探测一条路由的思考开关线协议形态（ADR-002 D2）。
///
/// 流程：先发基线请求（不下发开关）确认真有思考信号——模型不思考或网关不返回
/// `reasoning_tokens` / `message.reasoning` 时返回 `None`（调用方不写库，宁缺勿错）；
/// 有思考信号后依次对候选形态下发「关思考」，第一个观测到 [`ThinkingSignal::Idle`]
/// 的形态即为结果；全部不生效返回 `Some(ThinkingFormat::Unsupported)`。
///
/// 探测自带 HTTP（直接读原始 JSON，不经 `parse_response`），因此无需给 `Usage`
/// 新增 `reasoning_tokens` 字段。调用方仅在 `capabilities.thinking_format` 为
/// `None` 时调用（显式配置优先，ADR-002 D1）。
pub async fn probe_thinking_format(
    base_url: &str,
    api_key: &str,
    model: &str,
    sampling: Option<&crate::capabilities::SamplingParams>,
) -> Option<ThinkingFormat> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(THINKING_PROBE_TIMEOUT)
        .build()
        .ok()?;
    // 基线：不下发任何开关。`None`（失败）与 `Idle`（无推理信号）都不写库。
    let baseline_body = thinking_probe_body(model, sampling, None);
    if probe_thinking_once(&client, &url, api_key, &baseline_body).await
        != Some(ThinkingSignal::Thinking)
    {
        return None;
    }
    for format in THINKING_PROBE_CANDIDATES {
        let body = thinking_probe_body(model, sampling, Some(format));
        if probe_thinking_once(&client, &url, api_key, &body).await == Some(ThinkingSignal::Idle) {
            return Some(format);
        }
    }
    Some(ThinkingFormat::Unsupported)
}

/// OpenAI 兼容模型源（用户自定义通用入口）。
///
/// 用户新增任意 openai 兼容供应商（OpenRouter / 48/v1 / 第三方网关）时统一落到这里；
/// 聊天走共享内核 [`chat`]。
pub struct OpenAiModelSource {
    id: String,
    base_url: String,
    api_key: Option<String>,
}

impl OpenAiModelSource {
    pub fn new(id: String, base_url: String, api_key: Option<String>) -> Self {
        Self { id, base_url, api_key }
    }

    /// 从模型同步配置构造（端点固定为官方 `/v1`，仅注入密钥）。
    pub fn from_sync(source: &crate::model_sources::ModelSyncSource) -> Self {
        Self::new(
            source.id.clone(),
            DEFAULT_BASE_URL.to_string(),
            Some(source.api_key.clone()),
        )
    }
}

#[async_trait]
impl ModelListProvider for OpenAiModelSource {
    async fn list_models(&self) -> Vec<ModelEntry> {
        list_standard_models(&self.id, &self.base_url, self.api_key.as_deref()).await
    }
}

#[cfg(test)]
#[path = "openai_compat_tests.rs"]
mod tests;

