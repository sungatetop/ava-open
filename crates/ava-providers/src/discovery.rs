//! 模型发现探测（discovery.rs）：带结构化错误分级的模型列表拉取。
//!
//! 服务商「获取模型」（即测试连接）交互需要把失败原因分级反馈给用户，
//! 而既有 [`crate::provider::ModelListProvider::list_models`] 把一切错误
//! 吞成空列表，无法区分「Key 无效」与「连不上」。本模块提供带错误分类的
//! OpenAI 兼容 `/models` 探测：
//!
//! - [`DiscoveryError::AuthFailed`]：401/403 → 提示检查 API Key；
//! - [`DiscoveryError::Unreachable`]：网络错误/超时/远端 5xx → 提示检查
//!   base_url 可达性；
//! - [`DiscoveryError::ProtocolMismatch`]：404/其他状态或响应非 OpenAI
//!   模型列表结构 → 提示协议不匹配，引导手动输入模型 ID。
//!
//! 已知厂商专用源（DashScope 原生分页等）仍走各自 `list_models`（端点固定
//! 失败概率低），空列表由调用方归为 `empty` 兜底。
//!
//! 语义对齐 dsh web `llm-pi-ai/src/discovery.ts`（401/403 → 检查 key；
//! 不可达 / 非 JSON 分级文案）。

use std::time::Duration;

use serde_json::Value;

use crate::capabilities::{parse_remote_model_entry, ModelCapabilities, ModelKind};
use crate::transport::transport_client;

/// 探测超时（列模型是轻量 GET，不应复用聊天发送的 300s 长超时）。
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// 模型发现失败的结构化分级。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryError {
    /// 401/403：API Key 无效或无权限。
    AuthFailed,
    /// 网络不可达 / 超时 / 远端 5xx。携带简要原因供文案拼接。
    Unreachable(String),
    /// 端点存在但响应不符合 OpenAI `/models` 结构（404 / 非 JSON / 缺 data）。
    ProtocolMismatch(String),
}

impl std::fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AuthFailed => write!(f, "API Key 无效或无权限（401/403）"),
            Self::Unreachable(reason) => write!(f, "无法连接该地址：{reason}"),
            Self::ProtocolMismatch(reason) => write!(f, "响应不符合 OpenAI 模型列表协议：{reason}"),
        }
    }
}

/// HTTP 状态码 → 错误分级（2xx 之外）。
fn classify_status(status: u16) -> DiscoveryError {
    match status {
        401 | 403 => DiscoveryError::AuthFailed,
        s if s >= 500 => DiscoveryError::Unreachable(format!("远端服务错误（HTTP {s}）")),
        s => DiscoveryError::ProtocolMismatch(format!("HTTP {s}")),
    }
}

/// 响应体 → 模型列表解析（可测的纯函数）。
///
/// 期望 OpenAI 结构 `{"data": [{"id": ...}, ...]}`；畸形条目跳过不整体失败。
fn parse_models_body(
    body: &Value,
) -> Result<Vec<(String, ModelKind, ModelCapabilities)>, DiscoveryError> {
    let Some(data) = body.get("data").and_then(Value::as_array) else {
        return Err(DiscoveryError::ProtocolMismatch(
            "缺少 data 数组字段".into(),
        ));
    };
    Ok(data
        .iter()
        .filter_map(|m| {
            let id = m.get("id").and_then(Value::as_str)?.to_string();
            let (kind, caps) = parse_remote_model_entry(&id, m);
            Some((id, kind, caps))
        })
        .collect())
}

/// 按 OpenAI 兼容协议探测 `GET {base_url}/models`。
///
/// `base_url` 使用表单当前值（可为尚未保存的 custom 行），探测不落盘。
/// 返回 `(model_id, kind, capabilities)` 列表（kind/caps 由能力层推断）。
pub async fn probe_openai_models(
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<(String, ModelKind, ModelCapabilities)>, DiscoveryError> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut builder = transport_client().get(&url).timeout(PROBE_TIMEOUT);
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        builder = builder.bearer_auth(key);
    }
    let resp = builder.send().await.map_err(|e| {
        if e.is_timeout() {
            DiscoveryError::Unreachable("请求超时".into())
        } else {
            DiscoveryError::Unreachable(e.to_string())
        }
    })?;
    let status = resp.status();
    if !status.is_success() {
        return Err(classify_status(status.as_u16()));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|_| DiscoveryError::ProtocolMismatch("响应不是有效 JSON".into()))?;
    parse_models_body(&body)
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
