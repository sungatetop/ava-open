//! OpenAI 兼容 `/audio/transcriptions` 整段转写适配器（design §4.3/§12.3）。
//!
//! 最小公共面：multipart（`file` + `model`）+ `response_format=json` → `{text}`；
//! `language`/`prompt` 为可选能力（如 SiliconFlow 不支持则不传），由 capability 位表达。

use reqwest::multipart;

use crate::stt::cloud::{http_client, status_error};
use crate::stt::transcribe::Transcriber;
use crate::stt::{SttError, TranscribeAudio, TranscribeOptions};

/// OpenAI 兼容 transcriptions 转写器。
///
/// `base_url` 指到版本根（如 `https://api.openai.com/v1`、Groq `https://api.groq.com/openai/v1`），
/// 端点为 `{base_url}/audio/transcriptions`。
#[derive(Debug, Clone)]
pub struct Transcriptions {
    client: reqwest::Client,
    endpoint: String,
    api_key: String,
    model: String,
    capabilities: Capabilities,
}

/// 供应商能力位：不支持的字段一律不传（避免上游 400）。
#[derive(Debug, Clone, Copy, Default)]
pub struct Capabilities {
    pub language: bool,
    pub prompt: bool,
}

impl Transcriptions {
    pub fn new(base_url: &str, api_key: impl Into<String>, model: impl Into<String>) -> Result<Self, SttError> {
        Ok(Self {
            client: http_client()?,
            endpoint: format!("{}/audio/transcriptions", base_url.trim_end_matches('/')),
            api_key: api_key.into(),
            model: model.into(),
            capabilities: Capabilities::default(),
        })
    }

    /// 覆盖能力位（默认全部关闭，即最小公共面）。
    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }
}

impl Transcriber for Transcriptions {
    async fn transcribe(
        &self,
        audio: &TranscribeAudio,
        options: &TranscribeOptions,
    ) -> Result<String, SttError> {
        let mut form = multipart::Form::new()
            .text("model", self.model.clone())
            .text("response_format", "json")
            .part(
                "file",
                multipart::Part::bytes(audio.wav_bytes.clone())
                    .file_name("recording.wav")
                    .mime_str("audio/wav")
                    .map_err(|e| SttError::InvalidAudio(format!("wav mime: {e}")))?,
            );
        if let Some(language) = optional_text(self.capabilities.language, options.language.as_deref()) {
            form = form.text("language", language);
        }
        if let Some(prompt) = optional_text(self.capabilities.prompt, options.prompt.as_deref()) {
            form = form.text("prompt", prompt);
        }

        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(&self.api_key)
            .multipart(form)
            .send()
            .await
            .map_err(|e| SttError::Network(format!("transcriptions request failed: {e}")))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| SttError::Network(format!("transcriptions body read failed: {e}")))?;
        if !status.is_success() {
            return Err(status_error(status, &body));
        }

        #[derive(serde::Deserialize)]
        struct Response {
            text: String,
        }
        let parsed: Response = serde_json::from_str(&body)
            .map_err(|e| SttError::Upstream(format!("transcriptions response parse failed: {e}")))?;
        Ok(parsed.text.trim().to_owned())
    }
}

/// 能力位开启且请求值非空时才携带该表单字段。
fn optional_text(enabled: bool, value: Option<&str>) -> Option<String> {
    if !enabled {
        return None;
    }
    value.filter(|v| !v.is_empty()).map(str::to_owned)
}

#[cfg(test)]
#[path = "transcriptions_tests.rs"]
mod tests;
