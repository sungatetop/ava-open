//! OpenAI 兼容端点（`/v1/chat/completions`）。
//! 任意 OpenAI 格式客户端可将 ava 运行时当后端。

use std::sync::Arc;

use ava_providers::provider::Provider;
use ava_providers::types::{InputContentBlock, InputMessage, MessageRequest, Role};

/// 剥离 `provider:` 路由前缀（如 `qwen:Qwen/...` → `Qwen/...`）。
/// 无前缀时原样返回。
fn strip_provider_prefix(model: &str) -> String {
    match model.split_once(':') {
        Some((_, rest)) if !rest.is_empty() => rest.to_string(),
        _ => model.to_string(),
    }
}

/// OpenAI 兼容请求体（最小子集）。
#[derive(Debug, serde::Deserialize)]
pub struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub stream: bool,
}

#[derive(Debug, serde::Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

/// OpenAI 兼容响应。
#[derive(Debug, serde::Serialize)]
pub struct ChatCompletionResponse {
    pub id: String,
    pub object: &'static str,
    pub model: String,
    pub choices: Vec<ChatChoice>,
}

#[derive(Debug, serde::Serialize)]
pub struct ChatChoice {
    pub index: u32,
    pub message: ChatResponseMessage,
    pub finish_reason: Option<String>,
}

#[derive(Debug, serde::Serialize)]
pub struct ChatResponseMessage {
    pub role: String,
    pub content: String,
}

/// 处理一次 OpenAI 兼容 chat/completions 请求。
pub async fn handle_chat_completion(
    provider: Arc<dyn Provider>,
    req: ChatCompletionRequest,
) -> Result<ChatCompletionResponse, String> {
    let messages: Vec<InputMessage> = req
        .messages
        .into_iter()
        .map(|m| InputMessage {
            role: match m.role.as_str() {
                "assistant" => Role::Assistant,
                "system" => Role::System,
                _ => Role::User,
            },
            content: vec![InputContentBlock::Text { text: m.content }],
        })
        .collect();

    let request = MessageRequest {
        // 剥离 `provider:` 路由前缀，只把真正的模型名发给上游。
        model: strip_provider_prefix(&req.model),
        messages,
        max_tokens: req.max_tokens.unwrap_or(4096),
        temperature: req.temperature,
        stream: req.stream,
        ..Default::default()
    };

    let resp = provider
        .send_message(&request, /*on_retry*/ None)
        .await
        .map_err(|e| e.to_string())?;

    let content = resp.text();
    Ok(ChatCompletionResponse {
        id: format!("chatcmpl-{}", uuid::Uuid::new_v4().simple()),
        object: "chat.completion",
        model: resp.model,
        choices: vec![ChatChoice {
            index: 0,
            message: ChatResponseMessage {
                role: "assistant".into(),
                content,
            },
            finish_reason: resp.stop_reason,
        }],
    })
}
