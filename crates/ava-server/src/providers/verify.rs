//! Provider 密钥校验（借鉴 OpenWorker `providers/base.py` 的 `verify_provider_key`）。
//! 用配置发起真实最小 API 调用，返回密钥有效/无效。

use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_providers::types::{InputMessage, MessageRequest};

/// 校验结果。
#[derive(Debug, Clone, serde::Serialize)]
pub struct VerifyResult {
    pub ok: bool,
    pub model: String,
    /// 校验尝试返回的模型名（成功时）。
    pub responded_model: Option<String>,
    pub error: Option<String>,
}

/// 用 OpenAI 兼容 Provider 配置发起真实最小调用校验密钥。
pub async fn verify_openai_key(base_url: &str, api_key: &str, model: &str) -> VerifyResult {
    let client = OpenAiClient::new(OpenAiConfig::new(base_url, Some(api_key.to_string())));
    let request = MessageRequest {
        model: model.to_string(),
        messages: vec![InputMessage::user_text("ping")],
        max_tokens: 4,
        temperature: Some(0.0),
        ..Default::default()
    };

    match client.send_message(&request, /*on_retry*/ None).await {
        Ok(resp) => VerifyResult {
            ok: true,
            model: model.to_string(),
            responded_model: Some(resp.model),
            error: None,
        },
        Err(e) => VerifyResult {
            ok: false,
            model: model.to_string(),
            responded_model: None,
            error: Some(e.to_string()),
        },
    }
}
