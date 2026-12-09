//! 错误类型。

use thiserror::Error;

/// 统一的 provider 错误。
#[derive(Debug, Error)]
pub enum ApiError {
    #[error("HTTP 请求失败: {0}")]
    Http(#[from] reqwest::Error),

    #[error("JSON 序列化/反序列化失败: {0}")]
    Json(#[from] serde_json::Error),

    #[error("provider 返回错误 (HTTP {status}): {message}")]
    Provider {
        status: u16,
        message: String,
        body: String,
    },

    #[error("无效的 SSE 帧: {0}")]
    InvalidSseFrame(String),

    #[error("流结束但未收到 message_stop")]
    StreamEnded,

    #[error("流式响应空闲超时：{idle_secs}s 内未收到任何数据")]
    StreamIdleTimeout {
        /// 空闲超时阈值（秒）。
        idle_secs: u64,
    },

    #[error("缺少必需字段: {0}")]
    MissingField(String),

    #[error("无效的请求配置: {0}")]
    InvalidConfig(String),
}

impl ApiError {
    /// 是否为瞬时可重试错误：HTTP 408/429/5xx（含 Anthropic 529 overloaded），
    /// 以及 reqwest 的超时/连接/body 传输错误（连接重置、截断）。4xx 语义错误
    /// （400/401/403/422 等）不可重试。
    ///
    /// 流消费级重试（[`crate::transport::retrying_stream`]）据此判定：
    /// [`ApiError::StreamIdleTimeout`] 同为可重试——错误进流后由重试包装触发
    /// 整请求重建重发，不再是「一次超时即终局」。
    pub fn is_retryable(&self) -> bool {
        match self {
            ApiError::Http(e) => e.is_timeout() || e.is_connect() || e.is_body(),
            ApiError::Provider { status, .. } => {
                matches!(status, 408 | 429 | 500 | 502 | 503 | 504 | 529)
            }
            ApiError::StreamIdleTimeout { .. } => true,
            ApiError::Json(_)
            | ApiError::InvalidSseFrame(_)
            | ApiError::StreamEnded
            | ApiError::MissingField(_)
            | ApiError::InvalidConfig(_) => false,
        }
    }

    /// 请求体超过网关/服务商大小上限：HTTP 413，或 400 且错误体明确提示
    /// 请求体超限（如 DashScope "Exceeded limit on max bytes to request body"）。
    /// 引擎侧据此做一次去媒体重试；其余 400 语义错误不在此列。
    pub fn is_payload_too_large(&self) -> bool {
        match self {
            ApiError::Provider { status, message, body } => {
                if *status == 413 {
                    return true;
                }
                if *status == 400 {
                    let hay = format!("{message}\n{body}").to_lowercase();
                    return hay.contains("exceeded limit on max bytes to request body")
                        || hay.contains("request entity too large")
                        || hay.contains("payload too large");
                }
                false
            }
            _ => false,
        }
    }

    /// 重试通知用短原因标签。
    pub fn retry_reason(&self) -> String {
        match self {
            ApiError::Http(e) if e.is_timeout() => "请求超时".to_string(),
            ApiError::Http(_) => "网络错误".to_string(),
            ApiError::Provider { status, .. } => format!("HTTP {status}"),
            ApiError::StreamIdleTimeout { .. } => "响应超时".to_string(),
            _ => "请求错误".to_string(),
        }
    }
}

/// 解析 OpenAI / Anthropic / Gemini 风格错误体（`{"error":{"message":...}}`）。
///
/// DashScope 原生错误体格式不同，由 dashscope 模块的 `parse_native_error` 自行解析。
pub(crate) fn parse_json_error(status: u16, body: &str) -> ApiError {
    let message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| "unknown error".to_string());
    ApiError::Provider { status, message, body: body.to_string() }
}

/// 便捷别名。
pub type Result<T> = std::result::Result<T, ApiError>;

#[cfg(test)]
#[path = "error_tests.rs"]
mod tests;
