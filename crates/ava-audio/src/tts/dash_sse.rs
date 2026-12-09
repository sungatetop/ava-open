//! DashScope CosyVoice HTTP SSE 适配器（design §3.1；2026-10-12 实测首包 488–538 ms）。
//!
//! 实测协议（experiments/local-tts/cloud-bench/tts_cloud.py 已打通）：
//! - POST `{base}/api/v1/services/audio/tts/SpeechSynthesizer`；
//! - headers：Bearer 鉴权 + `X-DashScope-SSE: enable`；
//! - body：`{model, input:{text}, parameters:{voice, format:"wav", sample_rate, rate}}`；
//! - 响应 SSE `data:` 行 → `output.audio.data`（Base64 分块），顺序拼接即完整 WAV
//!   （`format=wav` 时首块含 RIFF 头）。

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::json;

use crate::tts::engine::{SynthesizedAudio, TtsEngine};
use crate::tts::{SynthOptions, TtsError, wav};

/// DashScope CosyVoice HTTP SSE TTS 适配器。
///
/// `base_url` 指到域名根（如 `https://dashscope.aliyuncs.com`），
/// 端点为 `{base_url}/api/v1/services/audio/tts/SpeechSynthesizer`。
#[derive(Debug, Clone)]
pub struct DashSseCloudTts {
    client: reqwest::Client,
    endpoint: String,
    api_key: String,
    model: String,
}

impl DashSseCloudTts {
    pub fn new(base_url: &str, api_key: impl Into<String>, model: impl Into<String>) -> Result<Self, TtsError> {
        Ok(Self {
            client: reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(30))
                .build()
                .map_err(|e| TtsError::Network(format!("failed to build http client: {e}")))?,
            endpoint: format!(
                "{}/api/v1/services/audio/tts/SpeechSynthesizer",
                base_url.trim_end_matches('/')
            ),
            api_key: api_key.into(),
            model: model.into(),
        })
    }
}

impl TtsEngine for DashSseCloudTts {
    async fn synthesize(&self, text: &str, opts: &SynthOptions) -> Result<SynthesizedAudio, TtsError> {
        if text.trim().is_empty() {
            return Err(TtsError::InvalidInput("text is empty".into()));
        }
        let body = json!({
            "model": self.model,
            "input": { "text": text },
            "parameters": {
                "voice": opts.voice,
                "format": "wav",
                "sample_rate": 24000,
                "rate": opts.speed,
            },
        });

        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(&self.api_key)
            .header("X-DashScope-SSE", "enable")
            .json(&body)
            .send()
            .await
            .map_err(|e| TtsError::Network(format!("dash tts request failed: {e}")))?;
        let status = response.status();
        if !status.is_success() {
            let raw = response
                .text()
                .await
                .map_err(|e| TtsError::Network(format!("dash tts body read failed: {e}")))?;
            return Err(status_error(status, &raw));
        }

        let mut collector = SseAudioCollector::default();
        let mut buf: Vec<u8> = Vec::new();
        let mut response = response;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| TtsError::Network(format!("dash tts stream read failed: {e}")))?
        {
            buf.extend_from_slice(&chunk);
            while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line[..line.len() - 1]);
                collector.feed_line(line.trim_end_matches('\r'))?;
            }
        }
        let wav_bytes = collector.finish()?;
        let sample_rate = wav::parse_header(&wav_bytes)?.sample_rate;
        Ok(SynthesizedAudio { wav_bytes, sample_rate })
    }
}

/// 非成功状态码 → [`TtsError`]：401/403 映射鉴权失败，其余按上游协议错误并附带
/// 截断后的响应体。
fn status_error(status: reqwest::StatusCode, body: &str) -> TtsError {
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return TtsError::Auth(format!("upstream returned {status}"));
    }
    let body = body.trim();
    let body = if body.chars().count() > 300 {
        let truncated: String = body.chars().take(300).collect();
        format!("{truncated}…")
    } else {
        body.to_owned()
    };
    TtsError::Upstream(format!("upstream returned {status}: {body}"))
}

/// SSE 音频收集器：喂入 `data:` 行，解码 `output.audio.data` Base64 分块并按序拼接。
#[derive(Default)]
struct SseAudioCollector {
    chunks: Vec<Vec<u8>>,
}

impl SseAudioCollector {
    fn feed_line(&mut self, line: &str) -> Result<(), TtsError> {
        let Some(data) = line.strip_prefix("data:") else {
            return Ok(()); // event:/空行/注释行忽略
        };
        let payload: serde_json::Value = serde_json::from_str(data.trim())
            .map_err(|e| TtsError::Upstream(format!("dash tts sse parse failed: {e}")))?;
        if payload.pointer("/output/task_status").and_then(|s| s.as_str()) == Some("FAILED") {
            let message = payload
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("unknown tts failure");
            return Err(TtsError::Upstream(message.to_owned()));
        }
        if let Some(b64) = payload.pointer("/output/audio/data").and_then(|d| d.as_str()) {
            let bytes = STANDARD
                .decode(b64)
                .map_err(|e| TtsError::Upstream(format!("dash tts audio decode failed: {e}")))?;
            self.chunks.push(bytes);
        }
        Ok(())
    }

    fn finish(self) -> Result<Vec<u8>, TtsError> {
        let total: usize = self.chunks.iter().map(Vec::len).sum();
        let mut bytes = Vec::with_capacity(total);
        for chunk in &self.chunks {
            bytes.extend_from_slice(chunk);
        }
        if bytes.is_empty() {
            return Err(TtsError::Upstream("no audio data in dash tts sse stream".into()));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
#[path = "dash_sse_tests.rs"]
mod tests;
