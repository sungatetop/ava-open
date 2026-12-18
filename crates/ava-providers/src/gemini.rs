//! Gemini 原生 provider（Google Generative Language API `generateContent` / `streamGenerateContent`）。
//!
//! 配置（api_key）显式传入，不从环境变量读取。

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
    data_url_text, file_attachment_note, parse_data_url, ContentBlock, ContentBlockDelta,
    InputContentBlock, InputMessage, MessageRequest, MessageResponse, Role, StreamEvent,
    ToolResultContentBlock, Usage,
};

/// 默认 base_url。
pub const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

/// Gemini provider 配置（显式传入）。
#[derive(Debug, Clone)]
pub struct GeminiConfig {
    pub base_url: String,
    pub api_key: String,
}

impl GeminiConfig {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self { base_url: base_url.into(), api_key: api_key.into() }
    }
}

/// Gemini 客户端。
pub struct GeminiClient {
    http: reqwest::Client,
    config: GeminiConfig,
}

impl GeminiClient {
    pub fn new(config: GeminiConfig) -> Self {
        Self { http: transport_client(), config }
    }

    fn models_url(&self, model: &str) -> String {
        format!(
            "{}/models/{}:generateContent",
            self.config.base_url.trim_end_matches('/'),
            model
        )
    }

    fn render_body(&self, request: &MessageRequest) -> Result<Value> {
        let contents = render_contents(&request.messages);
        let mut body = json!({ "contents": contents });
        if let Some(system) = &request.system {
            body["systemInstruction"] =
                json!({ "parts": [{ "text": system }] });
        }
        if let Some(tools) = &request.tools {
            body["tools"] = json!([{ "functionDeclarations": tools }]);
        }
        if let Some(temp) = request.temperature {
            body["generationConfig"] = json!({ "temperature": temp });
        }
        // 采样面（Gemini 原生 generationConfig 字段名：topP / topK）。
        if let Some(top_p) = request.top_p {
            body["generationConfig"]["topP"] = json!(top_p);
        }
        if let Some(top_k) = request.top_k {
            body["generationConfig"]["topK"] = json!(top_k);
        }
        Ok(body)
    }

    pub async fn send_message(
        &self,
        request: &MessageRequest,
        on_retry: Option<RetryListener<'_>>,
    ) -> Result<MessageResponse> {
        let body = self.render_body(request)?;
        // 压缩影子请求归因头（对齐 dsh `x-deepseek-harness-compact`）。
        let compaction = request.compaction;
        let response = send_with_retry(
            &DEFAULT_RETRY_POLICY,
            || {
                let mut req = self
                    .http
                    .post(self.models_url(request.bare_model()))
                    .query(&[("key", &self.config.api_key)])
                    .json(&body)
                    .timeout(SEND_TIMEOUT);
                if compaction {
                    req = req.header("x-ava-compact", "1");
                }
                req
            },
            crate::error::parse_json_error,
            on_retry,
        )
        .await?;
        let text = response.text().await?;
        parse_response(request.bare_model(), &text)
    }

    pub async fn stream_message(
        &self,
        request: &MessageRequest,
        _on_retry: Option<RetryListener<'_>>,
    ) -> Result<EventStream> {
        let body = self.render_body(request)?;
        let ttft = first_byte_timeout(body_scale_tokens(&body));
        let http = self.http.clone();
        let base_url = self.config.base_url.clone();
        let api_key = self.config.api_key.clone();
        let model = request.bare_model().to_string();
        // 压缩影子请求归因头（对齐 dsh `x-deepseek-harness-compact`）。
        let compaction = request.compaction;
        let make = move || {
            let body = body.clone();
            let (http, base_url, api_key, model) =
                (http.clone(), base_url.clone(), api_key.clone(), model.clone());
            Box::pin(async move {
                let url = format!(
                    "{}/models/{}:streamGenerateContent",
                    base_url.trim_end_matches('/'),
                    model
                );
                // 重试进度不设回调：闭包须 'static，进度经合成事件单源下发。
                let response = send_with_retry(
                    &DEFAULT_RETRY_POLICY,
                    || {
                        let mut req = http
                            .post(&url)
                            .query(&[("key", api_key.as_str()), ("alt", "sse")])
                            .json(&body);
                        if compaction {
                            req = req.header("x-ava-compact", "1");
                        }
                        req
                    },
                    crate::error::parse_json_error,
                    None,
                )
                .await?;
                Ok(GeminiSseStream::new(response, ttft))
            }) as BoxFuture<'static, Result<GeminiSseStream>>
        };
        let make = make;
        let first = make().await?;
        Ok(retrying_stream(first, make))
    }
}

#[async_trait]
impl Provider for GeminiClient {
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
        ProviderKind::Gemini
    }
}

fn render_contents(messages: &[InputMessage]) -> Vec<Value> {
    messages
        .iter()
        .map(|m| {
            let role = match m.role {
                Role::User => "user",
                Role::Assistant => "model",
                Role::System => "user",
                Role::Tool => "user",
            };
            let parts = m
                .content
                .iter()
                .map(|block| match block {
                    InputContentBlock::Text { text } => json!({ "text": text }),
                    InputContentBlock::Thinking { thinking } => {
                        json!({ "thought": true, "text": thinking })
                    }
                    // 图片附件：Gemini 用 inline_data（base64 + mime）。
                    InputContentBlock::Image { image_url } => match parse_data_url(image_url) {
                        Some((mime, data)) => json!({
                            "inline_data": { "mime_type": mime, "data": data }
                        }),
                        None => json!({ "text": "[image attachment]" }),
                    },
                    // 文件附件：text/* data URL（旧会话内联形态）内联为文本
                    // part；二进制 data URL（PDF）走 inline_data；file:// 引用
                    // （文档类附件引用化）降级为「附件名 + 路径」注记。
                    InputContentBlock::File { name, file_data } => match data_url_text(file_data) {
                        Some(text) => json!({
                            "text": format!("<file name=\"{name}\">\n{text}\n</file>")
                        }),
                        None => match parse_data_url(file_data) {
                            Some((mime, data)) => json!({
                                "inline_data": { "mime_type": mime, "data": data }
                            }),
                            // file:// 引用（文档类附件引用化）：Gemini 无本地文件
                            // 通道，降级为「附件名 + 路径」注记。
                            None => json!({ "text": file_attachment_note(name, file_data) }),
                        },
                    },
                    // 视频：Gemini 用 inline_data（data URI 拆分）；不合法的 data URL 降级占位。
                    InputContentBlock::Video { video_url } => match parse_data_url(video_url) {
                        Some((mime, data)) => json!({
                            "inline_data": { "mime_type": mime, "data": data }
                        }),
                        None => json!({ "text": "[video attachment]" }),
                    },
                    InputContentBlock::ToolUse { id: _, name, input } => json!({
                        "functionCall": { "name": name, "args": input }
                    }),
                    InputContentBlock::ToolResult(ToolResultContentBlock {
                        tool_use_id,
                        content,
                        images,
                        is_error,
                    }) => {
                        // 附带图片：Gemini functionResponse 的 response 支持 parts 数组，
                        // 图片用 inline_data（base64），供多模态模型查看截图。
                        let response: Value = if images.is_empty() {
                            json!({ "name": tool_use_id, "content": content, "is_error": is_error })
                        } else {
                            let mut parts: Vec<Value> = Vec::new();
                            if !content.is_empty() {
                                parts.push(json!({ "text": content }));
                            }
                            for url in images {
                                if let Some((mime, data)) = parse_data_url(url) {
                                    parts.push(json!({
                                        "inline_data": { "mime_type": mime, "data": data },
                                    }));
                                }
                            }
                            json!({ "name": tool_use_id, "content": parts, "is_error": is_error })
                        };
                        json!({
                            "functionResponse": {
                                "name": tool_use_id,
                                "response": response,
                            }
                        })
                    }
                })
                .collect::<Vec<_>>();
            json!({ "role": role, "parts": parts })
        })
        .collect()
}

fn parse_response(model: &str, body: &str) -> Result<MessageResponse> {
    let value: Value = serde_json::from_str(body)?;
    let mut content = Vec::new();

    if let Some(candidates) = value.get("candidates").and_then(Value::as_array) {
        if let Some(candidate) = candidates.first() {
            if let Some(parts) = candidate.pointer("/content/parts").and_then(Value::as_array) {
                for part in parts {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        content.push(ContentBlock::Text { text: text.to_string() });
                    }
                    if let Some(fc) = part.get("functionCall").and_then(Value::as_object) {
                        let id = fc
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let name = fc.get("name").and_then(Value::as_str).unwrap_or_default();
                        let args = fc.get("args").cloned().unwrap_or(Value::Null);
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

    let mut usage = Usage::default();
    if let Some(u) = value.get("usageMetadata") {
        usage.input_tokens = u.get("promptTokenCount").and_then(Value::as_u64).unwrap_or(0) as u32;
        usage.output_tokens =
            u.get("candidatesTokenCount").and_then(Value::as_u64).unwrap_or(0) as u32;
        usage.cache_read =
            u.get("cachedContentTokenCount").and_then(Value::as_u64).unwrap_or(0) as u32;
    }

    Ok(MessageResponse {
        model: model.to_string(),
        content,
        usage,
        stop_reason: value
            .pointer("/candidates/0/finishReason")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        request_id: value
            .get("responseId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    })
}

/// Gemini 流式响应包装（SSE）。
struct GeminiSseStream {
    bytes: IdleTimeoutStream,
    parser: SseParser,
    buffer: std::collections::VecDeque<StreamEvent>,
    done: bool,
}

impl GeminiSseStream {
    fn new(response: reqwest::Response, first_byte: Duration) -> Self {
        let bytes = response_stream(response, first_byte);
        Self {
            bytes,
            parser: SseParser::new(),
            buffer: std::collections::VecDeque::new(),
            done: false,
        }
    }
}

impl futures_util::Stream for GeminiSseStream {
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
                                self.buffer.push_back(translate_event(&event));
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
                                self.buffer.push_back(translate_event(&event));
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

fn translate_event(event: &crate::sse::SseEvent) -> StreamEvent {
    let value: Value = serde_json::from_str(&event.data).unwrap_or(Value::Null);
    // 每个 SSE data 是一个 GenerateContentResponse 片段。
    if let Some(candidates) = value.get("candidates").and_then(Value::as_array) {
        if let Some(candidate) = candidates.first() {
            if let Some(parts) = candidate.pointer("/content/parts").and_then(Value::as_array) {
                for part in parts {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        if !text.is_empty() {
                            return StreamEvent::ContentBlockDelta {
                                index: 0,
                                delta: ContentBlockDelta::TextDelta { text: text.to_string() },
                            };
                        }
                    }
                }
            }
            if let Some(finish) = candidate.get("finishReason").and_then(Value::as_str) {
                if !finish.is_empty() && finish != "STOP" {
                    return StreamEvent::MessageStop;
                }
            }
        }
    }
    // 无内容增量 → 作为 message_start 占位（保持流活跃）
    StreamEvent::MessageStart
}

// ===================================================================================
// GeminiModelSource：原生目录同步（`GET {base}/models?key=`）。
// ===================================================================================

use crate::models::{build_entry, ModelEntry, ModelKind};
use crate::provider::ModelListProvider;

/// Gemini 供应商模型源：原生 `/models` 目录同步（密钥经 `?key=` query 注入）。
pub struct GeminiModelSource {
    id: String,
    base_url: String,
    api_key: Option<String>,
}

impl GeminiModelSource {
    pub fn new(id: String, base_url: String, api_key: Option<String>) -> Self {
        Self { id, base_url, api_key }
    }

    /// 从模型同步配置构造（端点固定为官方 Generative Language API，仅注入密钥）。
    pub fn from_sync(source: &crate::model_sources::ModelSyncSource) -> Self {
        Self::new(
            source.id.clone(),
            DEFAULT_BASE_URL.to_string(),
            Some(source.api_key.clone()),
        )
    }
}

#[async_trait]
impl ModelListProvider for GeminiModelSource {
    async fn list_models(&self) -> Vec<ModelEntry> {
        let url = format!("{}/models", self.base_url.trim_end_matches('/'));
        let mut req = reqwest::Client::new().get(&url);
        if let Some(key) = &self.api_key {
            req = req.query(&[("key", key)]);
        }
        let Ok(resp) = req.send().await else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            tracing::warn!(status = %resp.status(), "Gemini /models 请求失败");
            return Vec::new();
        }
        let Ok(json) = resp.json::<Value>().await else {
            return Vec::new();
        };
        let arr = json["models"].as_array().cloned().unwrap_or_default();
        arr.iter()
            .filter_map(|entry| parse_gemini_model(&self.id, entry))
            .collect()
    }
}

/// 解析 Gemini `/models` 单条目：剥 `models/` 前缀；仅保留支持 `generateContent`
/// 的条目（embedding / aitech 等非对话条目不进模型引擎目录）。
pub fn parse_gemini_model(provider_id: &str, entry: &Value) -> Option<ModelEntry> {
    let raw_name = entry["name"].as_str()?;
    let model_id = raw_name.strip_prefix("models/").unwrap_or(raw_name);
    let methods: Vec<&str> = entry["supportedGenerationMethods"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !methods.is_empty() && !methods.contains(&"generateContent") {
        return None;
    }
    let name_raw = entry["displayName"].as_str().unwrap_or("");
    let name = if name_raw.is_empty() { model_id } else { name_raw };
    let normalized = json!({
        "id": model_id,
        "name": name,
        "description": entry["description"],
        "model_info": {
            "context_window": entry["inputTokenLimit"],
            "max_input_tokens": entry["inputTokenLimit"],
            "max_output_tokens": entry["outputTokenLimit"],
        },
    });
    Some(build_entry(provider_id, model_id, name, ModelKind::Chat, &normalized, None))
}

#[cfg(test)]
#[path = "gemini_tests.rs"]
mod tests;
