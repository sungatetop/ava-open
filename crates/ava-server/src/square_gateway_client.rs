//! square 网关模型清单客户端（Phase 2 A1）：以 square JWT 调企业广场
//! `GET {base}/square/v1/gateway/my/models`（D3 契约，Phase 1 已上线），
//! 返回强类型清单条目 + 默认模型 id。
//!
//! 形态对齐 [`crate::square_skill_client::SquareSkillClient`]（reqwest + 10 秒
//! 超时）。square REST 信封为 `{status: "success", data: ...}`（错误为
//! `{status: "error", message}`，HTTP 恒 200）；非 2xx 直接以状态码 + 响应体
//! 前缀归一为错误串，调用方（[`crate::square_models`]）据此降级。

use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

/// D3 契约单条模型清单条目（square 网关 `my/models` 返回体 `models[]` 元素）。
///
/// 全字段进 `entry_json`（D12 全量镜像），ava-server 仅按 `kind == "chat"`
/// 过滤后注入对话目录。
#[derive(Debug, Clone, Deserialize)]
pub struct SquareGatewayModel {
    /// 上游模型名（发给上游的 `model` 字段）。
    pub id: String,
    /// 模型类型（snake_case：chat / embedding / image_generation / …）。
    pub kind: String,
    /// 展示名。
    pub display_name: String,
    /// 简介。
    #[serde(default)]
    pub description: Option<String>,
    /// 是否推理模型。
    #[serde(default)]
    pub reasoning: Option<bool>,
    /// 能力对象（透传，Phase 1 未约定强 schema）。
    #[serde(default)]
    pub capabilities: Value,
    /// 上下文窗口（token 数）。
    #[serde(default)]
    pub context_window: Option<i64>,
    /// 协议（期望 `"openai"`）。
    #[serde(default)]
    pub protocol: Option<String>,
    /// 积分倍率（计费侧字段，原样保留进 `raw`）。
    #[serde(default)]
    pub credit_ratio: Option<Value>,
    /// 输入模态。
    #[serde(default)]
    pub input_modalities: Option<Vec<String>>,
    /// 输出模态。
    #[serde(default)]
    pub output_modalities: Option<Vec<String>>,
}

/// `my/models` 响应体（`data` 内）：`{models: [...], default_model_id: "..."}`。
#[derive(Debug, Deserialize)]
struct MyModelsResponse {
    models: Vec<SquareGatewayModel>,
    #[serde(default)]
    default_model_id: Option<String>,
}

/// square REST 信封：`ok()` → `{status: "success", data}`；`err()` →
/// `{status: "error", message}`（HTTP 恒 200，须按 status 判定成败）。
#[derive(Debug, Deserialize)]
struct Envelope {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    data: Option<MyModelsResponse>,
}

/// square 网关清单客户端（10 秒总超时）。
pub struct SquareGatewayClient {
    http: reqwest::Client,
    base: String,
}

impl SquareGatewayClient {
    /// 构建客户端；`base` 为已归一化的 square registry_url（容忍尾斜杠），10 秒总超时。
    pub fn new(base: &str) -> Result<Self, reqwest::Error> {
        Self::with_timeout(base, 10)
    }

    /// 内部构造（测试用短超时模拟超时路径）。
    fn with_timeout(base: &str, timeout_secs: u64) -> Result<Self, reqwest::Error> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(timeout_secs))
                .build()?,
            base: base.trim().trim_end_matches('/').to_string(),
        })
    }

    /// D3 契约：`GET {base}/square/v1/gateway/my/models`（Bearer square JWT）。
    ///
    /// 返回（清单条目全 kind, 默认模型 id）；**不做** kind 过滤（注入层按
    /// 对话目录语义过滤 `kind == "chat"`）。
    pub async fn fetch_my_models(
        &self,
        jwt: &str,
    ) -> Result<(Vec<SquareGatewayModel>, Option<String>), String> {
        let url = format!("{}/square/v1/gateway/my/models", self.base);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(jwt)
            .send()
            .await
            .map_err(|e| format!("无法连接企业广场: {e}"))?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| format!("读取企业广场清单响应失败: {e}"))?;
        if !status.is_success() {
            let snippet: String = body.chars().take(200).collect();
            return Err(format!("企业广场清单拉取失败（HTTP {status}）: {snippet}"));
        }
        let envelope: Envelope =
            serde_json::from_str(&body).map_err(|e| format!("企业广场清单响应解析失败: {e}"))?;
        if envelope.status.as_deref().is_some_and(|s| s != "success") {
            return Err(format!(
                "企业广场清单拉取失败: {}",
                envelope.message.unwrap_or_else(|| "未知错误".to_string())
            ));
        }
        let payload = envelope
            .data
            .ok_or_else(|| "企业广场清单响应解析失败: 缺少 data 字段".to_string())?;
        Ok((payload.models, payload.default_model_id))
    }
}

#[cfg(test)]
#[path = "square_gateway_client_tests.rs"]
mod tests;
