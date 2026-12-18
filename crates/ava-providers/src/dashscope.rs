//! DashScope 聊天（OpenAI 兼容协议）+ 模型同步（独立实现，不依赖 `openai_compat` 共享内核）。
//!
//! 模型引擎统一按 OpenAI 消息模型抽象（[`MessageRequest`] / [`MessageResponse`] /
//! [`StreamEvent`]）。DashScope 聊天请求走 **OpenAI 兼容模式**
//! `POST {base}/compatible-mode/v1/chat/completions`（标准 Chat Completions 线协议，
//! 流式为标准 SSE + `data: [DONE]`）：
//!
//! - 切换原因：百炼新签发的 key 调用原生 `/api/v1/services/aigc/...` 生成端点一律返回
//!   `400 {"code":"InvalidParameter","message":"url error..."}`（流式下 HTTP 头仍 200，
//!   错误经 SSE 帧下发）；兼容模式端点则正常服务。
//! - 历史缺陷：旧原生实现的 SSE 翻译器对错误帧静默跳过（找不到 `/output/choices/0`
//!   直接 return），引擎收到零内容流误判成功，前端出现无提示空回复。本实现的流式
//!   翻译器显式识别错误帧（`{"error":{...}}` 或平铺 `{"code","message"}`）并在
//!   `poll_next` 中优先上抛，绝不静默吞。
//! - 模型同步仍走 **原生** `/api/v1/models` 分页拉取（capabilities / prices 等元数据
//!   仅原生端点提供），与聊天协议解耦。
//!
//! 多模态内容块 → 兼容协议 content part 映射：
//!
//! | 内部块 | 兼容协议表达 |
//! | --- | --- |
//! | `Text` | `{"type":"text","text":...}` |
//! | `Image` | `{"type":"image_url","image_url":{"url":<url_or_data_uri>}}` |
//! | `Video` | `{"type":"video_url","video_url":<url>}` |
//! | `File` | `{"type":"file","file_url":<data_uri>}` |
//! | `Thinking` | 跳过（历史思考块不发回） |
//! | `ToolUse` | assistant 消息顶层 `tool_calls` |
//! | `ToolResult` | 独立 `{"role":"tool"}` 消息（图片降级为文本注记） |

use async_trait::async_trait;
use futures_util::future::BoxFuture;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::Duration;

use crate::error::{ApiError, Result};
use crate::models::{build_entry, derive_kind, ModelEntry};
use crate::provider::{EventStream, ModelListProvider, Provider, ProviderKind};
use crate::sse::SseParser;
use crate::transport::{
    body_scale_tokens, first_byte_timeout, response_stream, retrying_stream, send_with_retry,
    transport_client, IdleTimeoutStream, RetryListener, DEFAULT_RETRY_POLICY, SEND_TIMEOUT,
};
use crate::types::{
    data_url_text, file_attachment_note, file_reference_path, sanitize_for_request, ContentBlock,
    ContentBlockDelta, InputContentBlock, InputMessage, MessageRequest, MessageResponse,
    ResponseFormat, Role, StreamEvent, ThinkingKind, ToolResultContentBlock, Usage,
};

/// DashScope 原生端点（模型同步 `/models` 仍用原生协议）。
pub(crate) const DASHSCOPE_NATIVE: &str = "https://dashscope.aliyuncs.com/api/v1";

/// DashScope 聊天客户端（OpenAI 兼容协议转换，纯传输层，不含模型元数据/能力覆盖）。
pub struct DashScopeChatClient {
    http: reqwest::Client,
    /// 配置的 base_url（`chat_url` 内规范化，容忍裸域名/原生/兼容三种形态）。
    base_url: String,
    api_key: Option<String>,
}

impl DashScopeChatClient {
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        Self {
            http: transport_client(),
            base_url: base_url.into(),
            api_key,
        }
    }

    /// OpenAI 兼容聊天端点：规范化 base_url 后拼 `/compatible-mode/v1/chat/completions`。
    fn chat_url(&self) -> String {
        format!("{}/compatible-mode/v1/chat/completions", normalize_base_url(&self.base_url))
    }

    /// 发送一次请求，返回完整响应。
    pub async fn send(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<MessageResponse> {
        let body = render_compat_body(request)?;
        let url = self.chat_url();
        // 压缩影子请求归因头（对齐 dsh `x-deepseek-harness-compact`）。
        let compaction = request.compaction;
        let response = send_with_retry(
            &DEFAULT_RETRY_POLICY,
            || {
                let mut req =
                    self.http.post(url.clone()).header("content-type", "application/json");
                if let Some(key) = &self.api_key {
                    req = req.bearer_auth(key);
                }
                if compaction {
                    req = req.header("x-ava-compact", "1");
                }
                req.json(&body).timeout(SEND_TIMEOUT)
            },
            parse_compat_error,
            on_retry,
        )
        .await?;
        let text = response.text().await?;
        parse_compat_response(&request.model, &text)
    }

    /// 发送一次流式请求，返回事件流。
    ///
    /// 兼容模式为标准 OpenAI SSE：`stream: true` 即流式，无需原生端点的
    /// `X-DashScope-SSE` 请求头。流消费级整请求重试（对齐 dsh `llm/retry-started`）；
    /// 重试进度不设回调（闭包须 'static），经 `StreamEvent::Retrying` 合成事件下发。
    pub async fn stream(
        &self,
        request: &MessageRequest,
        _on_retry: Option<RetryListener<'_>>,
    ) -> Result<EventStream> {
        let body = render_compat_body(&request.with_streaming())?;
        let ttft = first_byte_timeout(body_scale_tokens(&body));
        let http = self.http.clone();
        let url = self.chat_url();
        let api_key = self.api_key.clone();
        // 压缩影子请求归因头（对齐 dsh `x-deepseek-harness-compact`）。
        let compaction = request.compaction;
        let make = move || {
            let body = body.clone();
            let (http, url, api_key) = (http.clone(), url.clone(), api_key.clone());
            Box::pin(async move {
                let response = send_with_retry(
                    &DEFAULT_RETRY_POLICY,
                    || {
                        let mut req =
                            http.post(url.clone()).header("content-type", "application/json");
                        if let Some(key) = &api_key {
                            req = req.bearer_auth(key);
                        }
                        if compaction {
                            req = req.header("x-ava-compact", "1");
                        }
                        req.json(&body)
                    },
                    parse_compat_error,
                    None,
                )
                .await?;
                Ok(DashScopeSseStream::new(response, ttft))
            }) as BoxFuture<'static, Result<DashScopeSseStream>>
        };
        let make = make;
        let first = make().await?;
        Ok(retrying_stream(first, make))
    }
}

#[async_trait]
impl Provider for DashScopeChatClient {
    async fn send_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<MessageResponse> {
        self.send(request, on_retry).await
    }

    async fn stream_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<EventStream> {
        self.stream(request, on_retry).await
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::DashScope
    }
}

// ---------------------------------------------------------------------------
// DashScopeSource：Provider（聊天委托 DashScopeChatClient）+ ModelListProvider
// ---------------------------------------------------------------------------

/// DashScope 供应商统一入口：
/// - 聊天委托给 [`DashScopeChatClient`]（OpenAI 兼容协议转换）。
/// - 模型同步：走原生 `/models`，按 IG/VG/TTS/ASR 能力分页拉取。
pub struct DashScopeSource {
    id: String,
    api_key: String,
    base_url: String,
    chat: DashScopeChatClient,
}

impl DashScopeSource {
    pub fn new(id: String, api_key: String, base_url: String) -> Self {
        // 模型同步依赖原生 /models：若配置的是 compatible-mode 端点，统一重标到原生端点；
        // 聊天端点由 chat_url 自行规范化，不受此处影响。
        let base = if base_url.trim().trim_end_matches('/').ends_with("/compatible-mode/v1") {
            DASHSCOPE_NATIVE.to_string()
        } else {
            base_url
        };
        let chat = DashScopeChatClient::new(base.clone(), Some(api_key.clone()));
        Self { id, api_key, base_url: base, chat }
    }

    /// 从模型同步配置构造（端点固定为原生 `/api/v1`，仅注入密钥）。
    pub fn from_sync(source: &crate::model_sources::ModelSyncSource) -> Self {
        Self::new(source.id.clone(), source.api_key.clone(), DASHSCOPE_NATIVE.to_string())
    }
}

#[async_trait]
impl Provider for DashScopeSource {
    async fn send_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<MessageResponse> {
        self.chat.send(request, on_retry).await
    }

    async fn stream_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<EventStream> {
        self.chat.stream(request, on_retry).await
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::DashScope
    }
}

#[async_trait]
impl ModelListProvider for DashScopeSource {
    /// 全量同步：DashScope 原生 `/api/v1/models`（不传 capabilities 返回所有模型，
    /// 含 TG / VU / Reasoning / IG / VG / TTS / ASR / Embedding 等）。
    async fn list_models(&self) -> Vec<ModelEntry> {
        let client = reqwest::Client::new();
        let mut out = Vec::new();
        let mut page_no = 1u32;
        loop {
            let url = format!(
                "{}/models?page_no={page_no}&page_size=100",
                self.base_url.trim_end_matches('/')
            );
            let Ok(resp) = client.get(&url).bearer_auth(&self.api_key).send().await else {
                return out;
            };
            if !resp.status().is_success() {
                return out;
            }
            let Ok(json) = resp.json::<Value>().await else { return out; };
            let arr = json
                .pointer("/output/models")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let fetched = arr.len();
            let total = json.pointer("/output/total").and_then(Value::as_u64).unwrap_or(0);
            for entry in arr {
                let mid = match entry["model"].as_str().or(entry["id"].as_str()) {
                    Some(m) => m.to_string(),
                    None => continue,
                };
                let name = entry["name"].as_str().unwrap_or(&mid);
                let kind = derive_kind(&mid, &entry);
                out.push(build_entry(
                    &self.id,
                    &mid,
                    name,
                    kind,
                    &entry,
                    entry["description"].as_str().map(String::from),
                ));
            }
            if fetched < 100 || (page_no as u64) * 100 >= total {
                break;
            }
            page_no += 1;
        }
        out
    }
}

/// 规范化 DashScope base_url：剥掉尾部已带的原生/兼容路径（`/compatible-mode/v1`、
/// `/compatible-mode`、`/api/v1`、`/v1`）与多余 `/`，返回纯 host 根。
///
/// 这样 `https://dashscope.aliyuncs.com`、`.../api/v1`、`.../compatible-mode/v1`
/// 三种配置形态都能拼出正确的兼容端点。
fn normalize_base_url(base_url: &str) -> String {
    let mut base = base_url.trim().trim_end_matches('/');
    for suffix in ["/compatible-mode/v1", "/compatible-mode", "/api/v1", "/v1"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            base = stripped.trim_end_matches('/');
            break;
        }
    }
    base.to_string()
}

/// 渲染 OpenAI 兼容请求体：统一消息模型 → `{ model, messages, max_tokens, ... }` 平铺结构。
fn render_compat_body(request: &MessageRequest) -> Result<Value> {
    // 思考配置 fail-loud 校验（对齐 dsh UNSUPPORTED_REASONING_EFFORT 契约）。
    request.validate_thinking().map_err(ApiError::InvalidConfig)?;
    let mut body = json!({
        "model": request.bare_model(),
        "messages": render_compat_messages(&request.messages, request.system.as_deref()),
        "stream": request.stream,
    });
    // 输出上限：0 = 未配置，字段省略（发 0 会被网关解读为「请求 0 输出 token」，
    // 直接 400）；省略时由供应商取默认。
    if request.max_tokens > 0 {
        body["max_tokens"] = json!(request.max_tokens);
    }
    if request.stream && request.stream_usage {
        // 流式请求要求服务端回传 usage chunk（choices 为空数组的收尾块），
        // 引擎据此驱动上下文占用快照与 autocompact 阈值判断。per-route 开关
        //（`stream_usage`，对齐 dsh streamOptions.includeUsage）：部分网关不认
        // 该字段会 400，按路由关闭——与 openai_compat 同契约。
        body["stream_options"] = json!({ "include_usage": true });
    }
    if let Some(temp) = request.temperature {
        body["temperature"] = json!(temp);
    }
    // 核采样未配置不下发（DashScope OpenAI 兼容模式不接受 top_k，仅下发 top_p）。
    if let Some(top_p) = request.top_p {
        body["top_p"] = json!(top_p);
    }
    if let Some(tools) = &request.tools {
        // OpenAI 兼容格式：每个工具包裹为 {"type":"function","function":{...}}，
        // 且 schema 字段名为 parameters（而非内部 input_schema）。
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
    // 思考开关：qwen3 思考模型经顶层 enable_thinking 控制（兼容模式无原生 thinking 字段）。
    // 强度 Off 即显式关思考（对齐 dsh：off 单档位同时驱动开关）。
    if let Some(t) = &request.thinking {
        body["enable_thinking"] = json!(t.kind == ThinkingKind::Enabled);
    }
    if let Some(effort) = request.reasoning_effort {
        body["enable_thinking"] = json!(effort.requires_thinking());
    }
    // 输出格式约束（对齐 OpenAI response_format）。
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

/// 把内部消息转为 OpenAI 兼容线协议消息数组。
///
/// - 纯文本消息 content 平铺为字符串；含多模态块时用 content parts 数组；
/// - `Thinking` 块跳过（历史思考块不发回）；
/// - assistant 的 `ToolUse` 块转为顶层 `tool_calls`；
/// - `ToolResult` 块转为独立 tool 消息（兼容模式 tool 消息不支持数组 content，
///   附带图片降级为文本注记）。
fn render_compat_messages(messages: &[InputMessage], system: Option<&str>) -> Vec<Value> {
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
        // 工具结果块：OpenAI 用独立 tool role 消息（带 tool_call_id）。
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
                    // 错误结果用 JSON 标记（对齐 openai_compat 的降级策略）。
                    let mut body_text = if *is_error {
                        format!(
                            "{{\"error\": \"tool call not executed\", \"detail\": {}}}",
                            json!(content)
                        )
                    } else {
                        content.clone()
                    };
                    // 兼容模式 tool 消息 content 仅支持字符串：图片降级为文本注记。
                    if !images.is_empty() {
                        body_text.push_str(&format!("\n[图片已省略: {} 张]", images.len()));
                    }
                    out.push(json!({
                        "role": "tool",
                        "tool_call_id": tool_use_id,
                        "content": body_text,
                    }));
                }
            }
            continue;
        }
        // 是否含多模态块（决定 content 用平铺字符串还是 parts 数组）。
        let has_media = m.content.iter().any(|b| {
            matches!(
                b,
                InputContentBlock::Image { .. }
                    | InputContentBlock::Video { .. }
                    | InputContentBlock::File { .. }
            )
        });
        let mut text = String::new();
        let mut parts: Vec<Value> = Vec::new();
        for block in &m.content {
            match block {
                InputContentBlock::Text { text: t } => {
                    if has_media {
                        if !t.is_empty() {
                            parts.push(json!({ "type": "text", "text": t }));
                        }
                    } else {
                        text.push_str(t);
                    }
                }
                InputContentBlock::Image { image_url } => parts.push(json!({
                    "type": "image_url",
                    "image_url": { "url": image_url },
                })),
                InputContentBlock::Video { video_url } => {
                    parts.push(json!({ "type": "video_url", "video_url": video_url }));
                }
                // 文件附件：text/* data URL（旧会话内联形态）内联为文本 part；
                // file:// 引用（文档类附件引用化）降级为「附件名 + 路径」注记；
                // 其余二进制 data URL（PDF）保持 file_url part 原状。
                InputContentBlock::File { name, file_data } => match data_url_text(file_data) {
                    Some(text) => parts.push(json!({
                        "type": "text",
                        "text": format!("<file name=\"{name}\">\n{text}\n</file>"),
                    })),
                    // file:// 引用（文档类附件引用化）：本地路径对云端无意义，
                    // 降级为「附件名 + 路径」注记；其余（历史 PDF data URL）
                    // 保持 file_url part 原状。
                    None if file_reference_path(file_data).is_some() => parts.push(json!({
                        "type": "text",
                        "text": file_attachment_note(name, file_data),
                    })),
                    None => parts.push(json!({ "type": "file", "file_url": file_data })),
                },
                // Thinking 不发回；ToolUse 在下方转为顶层 tool_calls。
                _ => {}
            }
        }
        let content = if has_media { Value::Array(parts) } else { json!(text) };
        let mut msg = json!({ "role": role, "content": content });
        // 工具调用：assistant 顶层 tool_calls（OpenAI 标准结构）。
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
        if !tool_calls.is_empty() {
            msg["tool_calls"] = Value::Array(tool_calls);
            msg["content"] = json!("");
        }
        out.push(msg);
    }
    out
}

/// 解析 OpenAI 兼容响应 → 统一 [`MessageResponse`]。
fn parse_compat_response(model: &str, body: &str) -> Result<MessageResponse> {
    let value: Value = serde_json::from_str(body)?;
    let mut content = Vec::new();
    if let Some(message) = value.pointer("/choices/0/message") {
        // 思考内容（qwen3 思考模型经 reasoning_content 返回）。
        let thinking = message.get("reasoning_content").and_then(Value::as_str);
        if let Some(t) = thinking.filter(|t| !t.is_empty()) {
            content.push(ContentBlock::Thinking { thinking: t.to_string() });
        }
        if let Some(text) = message.get("content").and_then(Value::as_str).filter(|t| !t.is_empty())
        {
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
    let usage = value.get("usage").map(parse_usage).unwrap_or_default();
    Ok(MessageResponse {
        model: model.to_string(),
        content,
        usage,
        // finish_reason 映射与 openai_compat 一致：length → max_tokens。
        stop_reason: value
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
            .map(map_stop_reason),
        request_id: value.get("id").and_then(Value::as_str).map(ToOwned::to_owned),
    })
}

/// 解析 OpenAI 兼容 usage 块。
fn parse_usage(usage: &Value) -> Usage {
    let prompt = usage.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
    let cached = usage
        .pointer("/prompt_tokens_details/cached_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    Usage {
        // prompt_tokens 已含缓存部分，减去才是新鲜输入（对齐 openai_compat）。
        input_tokens: prompt.saturating_sub(cached),
        output_tokens: usage.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0) as u32,
        cache_read: cached,
        cache_write: 0,
    }
}

/// finish_reason → 统一 stop_reason（`length` → `max_tokens`，与 openai_compat 一致）。
fn map_stop_reason(finish_reason: &str) -> String {
    match finish_reason {
        "length" => "max_tokens".to_string(),
        other => other.to_string(),
    }
}

/// 解析兼容端点错误体 → [`ApiError::Provider`]。
///
/// 优先 OpenAI 风格嵌套 `{"error":{"message":...}}`；兜底 DashScope 原生平铺
/// `{"code":...,"message":...}`；再兜底占位（原始错误体始终保留在 body 字段）。
fn parse_compat_error(status: u16, body: &str) -> ApiError {
    let value = serde_json::from_str::<Value>(body).ok();
    let message = value
        .as_ref()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| v.get("message").and_then(Value::as_str))
        })
        .unwrap_or("unknown error");
    ApiError::Provider {
        status,
        message: message.to_string(),
        body: body.to_string(),
    }
}

/// DashScope 兼容模式流式响应包装（OpenAI SSE：delta 增量 + 工具调用跨事件累积）。
struct DashScopeSseStream {
    bytes: IdleTimeoutStream,
    parser: SseParser,
    buffer: std::collections::VecDeque<StreamEvent>,
    done: bool,
    /// 正在累积的工具调用（index → (id, name, arguments)）。
    tool_calls: std::collections::BTreeMap<usize, (String, String, String)>,
    /// 流中识别到的错误帧（如 `{"error":{...}}`），poll_next 优先上抛。
    error: Option<ApiError>,
}

impl DashScopeSseStream {
    fn new(response: reqwest::Response, first_byte: Duration) -> Self {
        let bytes = response_stream(response, first_byte);
        Self {
            bytes,
            parser: SseParser::new(),
            buffer: std::collections::VecDeque::new(),
            done: false,
            tool_calls: std::collections::BTreeMap::new(),
            error: None,
        }
    }

    /// 翻译一个兼容模式 SSE 事件（delta 为逐 token 增量）。
    fn translate(&mut self, event: &crate::sse::SseEvent) {
        // 已识别到错误帧：忽略后续残余事件（poll_next 将上抛错误并结束流）。
        if self.error.is_some() {
            return;
        }
        if event.data.trim() == "[DONE]" {
            self.buffer.push_back(StreamEvent::MessageStop);
            return;
        }
        let value: Value = serde_json::from_str(&event.data).unwrap_or(Value::Null);
        // 错误帧兜底（修复历史静默吞错缺陷）：兼容端点失败时 HTTP 头仍 200，
        // 错误经 SSE data 帧下发。识别到即记录，poll_next 优先上抛，绝不静默吞。
        let is_error_frame = value.get("error").is_some()
            || (value.get("code").is_some()
                && value.get("message").is_some()
                && value.get("choices").is_none());
        if is_error_frame {
            self.error = Some(parse_compat_error(200, &event.data));
            return;
        }
        // 流式结尾 usage chunk（choices 为空数组或缺失，仅含 usage；
        // 中间 delta chunk 的 usage 为 null，须过滤避免误发零用量事件）。
        let choices_empty_or_absent = match value.get("choices") {
            Some(Value::Array(arr)) => arr.is_empty(),
            Some(_) => false,
            None => true,
        };
        if choices_empty_or_absent {
            if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
                self.buffer.push_back(StreamEvent::MessageDelta {
                    usage: Some(parse_usage(usage)),
                    stop_reason: None,
                });
            }
            return;
        }
        let Some(choice) = value.pointer("/choices/0") else {
            return;
        };
        // 流式 chunk 中 finish_reason 为字符串 "null"（并非 JSON null），
        // 表示尚未结束，须视作空值，避免每 chunk 都下发 stop_reason。
        let finish_reason = choice.get("finish_reason").and_then(Value::as_str).unwrap_or("");
        let finish_reason = if finish_reason == "null" { "" } else { finish_reason };
        let delta = choice.get("delta").unwrap_or(&Value::Null);
        // 思考增量（qwen3 思考模型经 reasoning_content 返回）。
        let thinking = delta.get("reasoning_content").and_then(Value::as_str).unwrap_or("");
        if !thinking.is_empty() {
            self.buffer.push_back(StreamEvent::ContentBlockDelta {
                index: 0,
                delta: ContentBlockDelta::ThinkingDelta { thinking: thinking.to_string() },
            });
        }
        // 文本增量。
        let text = delta.get("content").and_then(Value::as_str).unwrap_or("");
        if !text.is_empty() {
            self.buffer.push_back(StreamEvent::ContentBlockDelta {
                index: 0,
                delta: ContentBlockDelta::TextDelta { text: text.to_string() },
            });
        }
        // 工具调用增量：累积 id/name/arguments 片段。
        if let Some(arr) = delta.get("tool_calls").and_then(Value::as_array) {
            for tc in arr {
                let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let entry = self
                    .tool_calls
                    .entry(idx)
                    .or_insert_with(|| (String::new(), String::new(), String::new()));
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
            self.buffer.push_back(StreamEvent::MessageDelta {
                usage: None,
                stop_reason: Some(map_stop_reason(finish_reason)),
            });
        }
    }
}

impl futures_util::Stream for DashScopeSseStream {
    type Item = Result<StreamEvent>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        loop {
            // 优先上抛流中识别到的错误帧（修复静默吞错），随后清理残留并结束流。
            if let Some(err) = self.error.take() {
                self.done = true;
                self.buffer.clear();
                return std::task::Poll::Ready(Some(Err(err)));
            }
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

#[cfg(test)]
#[path = "dashscope_tests.rs"]
mod tests;
