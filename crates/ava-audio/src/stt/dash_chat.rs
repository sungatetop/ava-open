//! 阿里云百炼 compatible-mode chat/completions ASR 适配器（design §4.3/§12.2，已实测打通）。
//!
//! 请求组装严格遵循实测结论，不做开放式 content 拼接：
//! - `input_audio.data` 必须是 **Data URI** 字符串（裸 base64 报「URL 无效」）；
//! - user content **不得携带 text 块**（携带即 400 "dedicated task asr does not support this input"）；
//! - 热词/上下文走 system 消息（≤400 字符）；
//! - 语言偏置经 body 顶层非标准 `asr_options`（`language`）；
//! - 响应为 choices[0].message.content 纯文本。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::json;

use crate::stt::cloud::{http_client, status_error};
use crate::stt::transcribe::Transcriber;
use crate::stt::{SttError, TranscribeAudio, TranscribeOptions};

/// system 消息（热词/上下文）长度上限（design §12.2 实测值）。
const SYSTEM_MESSAGE_MAX_CHARS: usize = 400;

/// 阿里云 compatible-mode ASR 转写器。
///
/// `base_url` 指到版本根（如 `https://dashscope.aliyuncs.com/compatible-mode/v1`），
/// 端点为 `{base_url}/chat/completions`。
#[derive(Debug, Clone)]
pub struct DashChat {
    client: reqwest::Client,
    endpoint: String,
    api_key: String,
    model: String,
}

impl DashChat {
    pub fn new(base_url: &str, api_key: impl Into<String>, model: impl Into<String>) -> Result<Self, SttError> {
        Ok(Self {
            client: http_client()?,
            endpoint: format!("{}/chat/completions", base_url.trim_end_matches('/')),
            api_key: api_key.into(),
            model: model.into(),
        })
    }
}

impl Transcriber for DashChat {
    async fn transcribe(
        &self,
        audio: &TranscribeAudio,
        options: &TranscribeOptions,
    ) -> Result<String, SttError> {
        let mut messages = Vec::new();
        if let Some(hotwords) = options.prompt.as_deref().filter(|p| !p.is_empty()) {
            messages.push(json!({
                "role": "system",
                "content": truncate_chars(hotwords, SYSTEM_MESSAGE_MAX_CHARS),
            }));
        }
        messages.push(json!({
            "role": "user",
            "content": [{
                "type": "input_audio",
                "input_audio": {
                    "data": format!("data:audio/wav;base64,{}", STANDARD.encode(&audio.wav_bytes)),
                },
            }],
        }));

        let mut body = json!({ "model": self.model, "messages": messages });
        if let Some(language) = options.language.as_deref().filter(|l| !l.is_empty()) {
            body["asr_options"] = json!({ "language": language });
        }

        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| SttError::Network(format!("dash chat request failed: {e}")))?;
        let status = response.status();
        let raw = response
            .text()
            .await
            .map_err(|e| SttError::Network(format!("dash chat body read failed: {e}")))?;
        if !status.is_success() {
            return Err(status_error(status, &raw));
        }

        #[derive(serde::Deserialize)]
        struct Response {
            choices: Vec<Choice>,
        }
        #[derive(serde::Deserialize)]
        struct Choice {
            message: Message,
        }
        #[derive(serde::Deserialize)]
        struct Message {
            content: String,
        }
        let parsed: Response = serde_json::from_str(&raw)
            .map_err(|e| SttError::Upstream(format!("dash chat response parse failed: {e}")))?;
        let content = parsed
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| SttError::Upstream("dash chat response has no choices".to_owned()))?
            .message
            .content;
        Ok(content.trim().to_owned())
    }
}

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_owned()
    } else {
        value.chars().take(max).collect()
    }
}

#[cfg(test)]
#[path = "dash_chat_tests.rs"]
mod tests;
