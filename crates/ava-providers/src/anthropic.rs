//! Anthropic Messages API 实现。
//!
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
    data_url_text, file_attachment_note, parse_data_url, sanitize_for_request, ContentBlock,
    ContentBlockDelta, InputContentBlock, InputMessage, MessageRequest, MessageResponse,
    StreamEvent, ToolResultContentBlock, Usage,
};

/// 默认 base_url。
pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";

/// Anthropic provider 配置（显式传入）。
#[derive(Debug, Clone)]
pub struct AnthropicConfig {
    pub base_url: String,
    pub api_key: String,
}

impl AnthropicConfig {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self { base_url: base_url.into(), api_key: api_key.into() }
    }
}

/// Anthropic Messages 请求构造（客户端与流级重试闭包共用）。压缩影子请求
/// （`request.compaction`）附带 `x-ava-compact: 1` 归因头（对齐 dsh
/// `x-deepseek-harness-compact`）。
fn anthropic_messages_request(
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    compaction: bool,
) -> reqwest::RequestBuilder {
    let mut builder = http
        .post(format!("{}/v1/messages", base_url.trim_end_matches('/')))
        .header("content-type", "application/json")
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01");
    if compaction {
        builder = builder.header("x-ava-compact", "1");
    }
    builder
}

/// Anthropic 客户端。
pub struct AnthropicClient {
    http: reqwest::Client,
    config: AnthropicConfig,
}

impl AnthropicClient {
    pub fn new(config: AnthropicConfig) -> Self {
        Self {
            http: transport_client(),
            config,
        }
    }

    fn build_request(&self, compaction: bool) -> reqwest::RequestBuilder {
        anthropic_messages_request(&self.http, &self.config.base_url, &self.config.api_key, compaction)
    }

    fn render_body(&self, request: &MessageRequest) -> Result<Value> {
        let mut body = json!({
            "model": request.bare_model(),
            "max_tokens": request.max_tokens,
            "messages": render_messages(&request.messages),
            "stream": request.stream,
        });
        if let Some(system) = &request.system {
            body["system"] = json!(system);
        }
        if let Some(tools) = &request.tools {
            body["tools"] = json!(tools);
        }
        if let Some(tool_choice) = &request.tool_choice {
            body["tool_choice"] = json!({ "type": tool_choice });
        }
        if let Some(temp) = request.temperature {
            body["temperature"] = json!(temp);
        }
        // 采样面：Chat Completions 无对应概念，Anthropic 原生支持 top_p / top_k。
        if let Some(top_p) = request.top_p {
            body["top_p"] = json!(top_p);
        }
        if let Some(top_k) = request.top_k {
            body["top_k"] = json!(top_k);
        }
        Ok(body)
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
        let ttft = first_byte_timeout(body_scale_tokens(&body));
        let http = self.http.clone();
        let base_url = self.config.base_url.clone();
        let api_key = self.config.api_key.clone();
        let model = request.model.clone();
        let compaction = request.compaction;
        let make = move || {
            let body = body.clone();
            let (http, base_url, api_key, model) =
                (http.clone(), base_url.clone(), api_key.clone(), model.clone());
            Box::pin(async move {
                // 重试进度不设回调：闭包须 'static，进度经合成事件单源下发。
                let response = send_with_retry(
                    &DEFAULT_RETRY_POLICY,
                    || anthropic_messages_request(&http, &base_url, &api_key, compaction).json(&body),
                    crate::error::parse_json_error,
                    None,
                )
                .await?;
                Ok(SseStream::new(response, model, ttft))
            }) as BoxFuture<'static, Result<SseStream>>
        };
        let make = make;
        let first = make().await?;
        Ok(retrying_stream(first, make))
    }
}

#[async_trait]
impl Provider for AnthropicClient {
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
        ProviderKind::Anthropic
    }
}

/// 把内部消息转为 Anthropic 线协议消息。
fn render_messages(messages: &[InputMessage]) -> Vec<Value> {
    // 请求侧净化：剔除历史中畸形的 tool 调用与孤儿结果（落盘保持原样）。
    let messages = sanitize_for_request(messages);
    messages
        .iter()
        .map(|m| {
            let role = match m.role {
                crate::types::Role::User => "user",
                crate::types::Role::Assistant => "assistant",
                crate::types::Role::System => "system",
                crate::types::Role::Tool => "user",
            };
            let content = m
                .content
                .iter()
                .map(|block| match block {
                    InputContentBlock::Text { text } => {
                        json!({ "type": "text", "text": text })
                    }
                    InputContentBlock::Thinking { thinking } => {
                        // Anthropic 思考块：signature 由网关填充，这里仅给文本。
                        json!({ "type": "thinking", "thinking": thinking })
                    }
                    // 图片附件：Anthropic 用 image 块 + base64 source（data URL 需拆分）。
                    InputContentBlock::Image { image_url } => match parse_data_url(image_url) {
                        Some((media_type, data)) => json!({
                            "type": "image",
                            "source": { "type": "base64", "media_type": media_type, "data": data },
                        }),
                        None => json!({ "type": "text", "text": "[image attachment]" }),
                    },
                    // 文件附件：text/* data URL（旧会话内联形态）内联为文本块；
                    // 二进制 data URL（PDF）走 Anthropic document 块；file://
                    // 引用（文档类附件引用化）降级为「附件名 + 路径」注记。
                    InputContentBlock::File { name, file_data } => match data_url_text(file_data) {
                        Some(text) => {
                            json!({ "type": "text", "text": format!("<file name=\"{name}\">\n{text}\n</file>") })
                        }
                        None => match parse_data_url(file_data) {
                            Some((media_type, data)) => json!({
                                "type": "document",
                                "source": { "type": "base64", "media_type": media_type, "data": data },
                                "title": name,
                            }),
                            // file:// 引用（文档类附件引用化）：Anthropic 无本地
                            // 文件通道，降级为「附件名 + 路径」注记。
                            None => json!({ "type": "text", "text": file_attachment_note(name, file_data) }),
                        },
                    },
                    // 视频：Anthropic Messages API 不支持原生视频输入，降级为文本占位。
                    InputContentBlock::Video { .. } => {
                        json!({ "type": "text", "text": "[video attachment]" })
                    },
                    InputContentBlock::ToolUse { id, name, input } => json!({
                        "type": "tool_use",
                        "id": id,
                        "name": name,
                        "input": input,
                    }),
                    InputContentBlock::ToolResult(ToolResultContentBlock {
                        tool_use_id,
                        content,
                        images,
                        is_error,
                    }) => {
                        // 附带图片：Anthropic tool_result 的 content 支持多块数组
                        // `[{type:"text"},{type:"image",source:{base64}}]`，供多模态模型查看截图。
                        let content_value: Value = if images.is_empty() {
                            json!(content)
                        } else {
                            let mut blocks: Vec<Value> = Vec::new();
                            if !content.is_empty() {
                                blocks.push(json!({ "type": "text", "text": content }));
                            }
                            for url in images {
                                if let Some((media_type, data)) = parse_data_url(url) {
                                    blocks.push(json!({
                                        "type": "image",
                                        "source": { "type": "base64", "media_type": media_type, "data": data },
                                    }));
                                }
                            }
                            json!(blocks)
                        };
                        json!({
                            "type": "tool_result",
                            "tool_use_id": tool_use_id,
                            "content": content_value,
                            "is_error": is_error,
                        })
                    }
                })
                .collect::<Vec<_>>();
            json!({ "role": role, "content": content })
        })
        .collect()
}

fn parse_response(model: &str, body: &str) -> Result<MessageResponse> {
    let value: Value = serde_json::from_str(body)?;
    let content = value
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| match b.get("type").and_then(Value::as_str) {
                    Some("text") => b
                        .get("text")
                        .and_then(Value::as_str)
                        .map(|t| ContentBlock::Text { text: t.to_string() }),
                    Some("tool_use") => Some(ContentBlock::ToolUse {
                        id: b.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
                        name: b
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        input: b.get("input").cloned().unwrap_or(Value::Null),
                    }),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let usage = Usage {
        input_tokens: value
            .pointer("/usage/input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        output_tokens: value
            .pointer("/usage/output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cache_read: value
            .pointer("/usage/cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cache_write: value
            .pointer("/usage/cache_creation_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
    };

    Ok(MessageResponse {
        model: model.to_string(),
        content,
        usage,
        stop_reason: value
            .get("stop_reason")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        request_id: value
            .get("id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    })
}

/// 流式响应包装：把 SSE 帧翻译为 [`StreamEvent`]。
struct SseStream {
    bytes: IdleTimeoutStream,
    parser: SseParser,
    buffer: std::collections::VecDeque<StreamEvent>,
    done: bool,
}

impl SseStream {
    fn new(response: reqwest::Response, _model: String, first_byte: Duration) -> Self {
        let bytes = response_stream(response, first_byte);
        Self {
            bytes,
            parser: SseParser::new(),
            buffer: std::collections::VecDeque::new(),
            done: false,
        }
    }
}

impl futures_util::Stream for SseStream {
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
                                self.buffer.push_back(translate_event("", &event));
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
                    // flush 残留
                    match self.parser.finish() {
                        Ok(events) => {
                            for event in events {
                                self.buffer.push_back(translate_event("", &event));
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

fn translate_event(_model: &str, event: &crate::sse::SseEvent) -> StreamEvent {
    let value: Value = serde_json::from_str(&event.data).unwrap_or(Value::Null);
    match event.event.as_str() {
        "message_start" => StreamEvent::MessageStart,
        "content_block_start" => {
            let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let block = value
                .pointer("/content_block/type")
                .and_then(Value::as_str)
                .map(|t| {
                    if t == "text" {
                        ContentBlock::Text {
                            text: value
                                .pointer("/content_block/text")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                        }
                    } else {
                        ContentBlock::ToolUse {
                            id: value
                                .pointer("/content_block/id")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                            name: value
                                .pointer("/content_block/name")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                            input: Value::Null,
                        }
                    }
                })
                .unwrap_or(ContentBlock::Text { text: String::new() });
            StreamEvent::ContentBlockStart { index, block }
        }
        "content_block_delta" => {
            let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let delta_type = value
                .pointer("/delta/type")
                .and_then(Value::as_str)
                .unwrap_or("");
            let delta = if delta_type == "input_json_delta" {
                ContentBlockDelta::InputJsonDelta {
                    partial_json: value
                        .pointer("/delta/partial_json")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                }
            } else {
                ContentBlockDelta::TextDelta {
                    text: value
                        .pointer("/delta/text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                }
            };
            StreamEvent::ContentBlockDelta { index, delta }
        }
        "content_block_stop" => {
            let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            StreamEvent::ContentBlockStop { index }
        }
        "message_delta" => {
            let usage = value
                .pointer("/usage")
                .map(|u| Usage {
                    input_tokens: u
                        .get("input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32,
                    output_tokens: u
                        .get("output_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32,
                    cache_read: u
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32,
                    cache_write: u
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32,
                });
            let stop_reason = value
                .get("stop_reason")
                .and_then(Value::as_str)
                .map(String::from);
            StreamEvent::MessageDelta { usage, stop_reason }
        }
        "message_stop" => StreamEvent::MessageStop,
        "error" => StreamEvent::Error {
            message: value
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
        },
        _ => StreamEvent::MessageStart,
    }
}

// ===================================================================================
// AnthropicModelSource：原生目录同步（`GET {origin}/v1/models`）。
// ===================================================================================

use crate::models::{build_entry, ModelEntry, ModelKind};
use crate::provider::ModelListProvider;

/// Anthropic 供应商模型源：原生 `/v1/models` 目录同步（`x-api-key` + 版本头鉴权）。
pub struct AnthropicModelSource {
    id: String,
    base_url: String,
    api_key: Option<String>,
}

impl AnthropicModelSource {
    pub fn new(id: String, base_url: String, api_key: Option<String>) -> Self {
        Self { id, base_url, api_key }
    }

    /// 从模型同步配置构造（端点固定为官方 api.anthropic.com，仅注入密钥）。
    pub fn from_sync(source: &crate::model_sources::ModelSyncSource) -> Self {
        Self::new(
            source.id.clone(),
            DEFAULT_BASE_URL.to_string(),
            Some(source.api_key.clone()),
        )
    }

    /// 目录端点：base_url 尾部 `/v1` 剥一次，避免 `/v1/v1/models`。
    fn models_url(&self) -> String {
        let trimmed = self.base_url.trim_end_matches('/');
        let origin = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
        format!("{origin}/v1/models")
    }
}

#[async_trait]
impl ModelListProvider for AnthropicModelSource {
    async fn list_models(&self) -> Vec<ModelEntry> {
        let mut req = reqwest::Client::new().get(self.models_url());
        if let Some(key) = &self.api_key {
            req = req.header("x-api-key", key);
        }
        let req = req.header("anthropic-version", "2023-06-01");
        let Ok(resp) = req.send().await else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            tracing::warn!(status = %resp.status(), "Anthropic /v1/models 请求失败");
            return Vec::new();
        }
        let Ok(json) = resp.json::<Value>().await else {
            return Vec::new();
        };
        let arr = json["data"].as_array().cloned().unwrap_or_default();
        arr.iter()
            .filter_map(|entry| parse_anthropic_model(&self.id, entry))
            .collect()
    }
}

/// 解析 Anthropic `/v1/models` 单条目（`id` + `display_name`）。
pub fn parse_anthropic_model(provider_id: &str, entry: &Value) -> Option<ModelEntry> {
    let model_id = entry["id"].as_str()?;
    let name_raw = entry["display_name"].as_str().unwrap_or("");
    let name = if name_raw.is_empty() { model_id } else { name_raw };
    let normalized = json!({ "id": model_id, "name": name });
    Some(build_entry(provider_id, model_id, name, ModelKind::Chat, &normalized, None))
}

#[cfg(test)]
#[path = "anthropic_tests.rs"]
mod tests;
