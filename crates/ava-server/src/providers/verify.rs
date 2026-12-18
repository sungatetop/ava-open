//! Provider 密钥校验（借鉴 OpenWorker `providers/base.py` 的 `verify_provider_key`）。
//! 用配置发起真实最小 API 调用，返回密钥有效/无效。

use ava_providers::capabilities::SamplingParams;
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
///
/// 采样参数取模型记录里保存的配置（`capabilities.sampling`）——部分模型对取值
/// 有硬约束（Kimi 3.1 要求 `temperature=1`，火山引擎同类模型不接受 0 温度），
/// 硬编码会让本可用的配置测试失败。未配置时**不下发**该字段（`None` 走网关默认），
/// 而非发一个凭空的 0。
pub async fn verify_openai_key(
    base_url: &str,
    api_key: &str,
    model: &str,
    sampling: Option<&SamplingParams>,
) -> VerifyResult {
    let client = OpenAiClient::new(OpenAiConfig::new(base_url, Some(api_key.to_string())));
    let request = MessageRequest {
        model: model.to_string(),
        messages: vec![InputMessage::user_text("ping")],
        max_tokens: 4,
        temperature: sampling.and_then(|s| s.temperature),
        top_p: sampling.and_then(|s| s.top_p),
        top_k: sampling.and_then(|s| s.top_k),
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
