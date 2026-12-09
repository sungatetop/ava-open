//! ComfyUI 原生 API 的 HTTP 客户端（薄封装，业务编排在 [`crate::execute`]）。
//!
//! 端点契约均经本机实例实测（ComfyUI 0.37.4，设计文档 §2）：
//! - 连接测试 `GET /system_stats`；节点 schema `GET /object_info`
//! - 提交 `POST /prompt`（400 + node_errors / 401 / 其他非 2xx 均映射为领域错误）
//! - 轮询 `GET /history/{id}`（终态判定见 [`crate::history`]）
//! - 上传 `POST /upload/image?overwrite=true&type=input`（multipart 字段 `image`）
//! - 下载 `GET /view?filename&subfolder&type`

use serde::Deserialize;
use serde_json::Value;

use crate::config::ComfyConfig;
use crate::error::ComfyError;
use crate::history::OutputFile;

/// 上传结果（回填 `LoadImage.image` 用）。
#[derive(Debug, Clone, Deserialize)]
pub struct UploadedImage {
    /// 服务端保存名（含扩展名），即 `LoadImage` 的 `image` 字段值。
    pub name: String,
    /// 服务端子目录（通常为空）。
    #[serde(default)]
    pub subfolder: String,
}

/// ComfyUI 原生 API 客户端（可克隆，内部为 `reqwest::Client`）。
#[derive(Debug, Clone)]
pub struct ComfyClient {
    http: reqwest::Client,
    cfg: ComfyConfig,
}

impl ComfyClient {
    /// 创建客户端。
    ///
    /// # Errors
    /// 底层 HTTP 客户端构建失败时返回 [`ComfyError::Connection`]。
    pub fn new(cfg: ComfyConfig) -> Result<Self, ComfyError> {
        Ok(Self {
            http: reqwest::Client::new(),
            cfg,
        })
    }

    /// 连接配置。
    pub fn config(&self) -> &ComfyConfig {
        &self.cfg
    }

    /// 连接测试：实例版本 / GPU 信息（`GET /system_stats`）。
    pub async fn system_stats(&self) -> Result<Value, ComfyError> {
        self.get_json("/system_stats", &[]).await
    }

    /// 节点 schema：class_type → 输入类型/枚举/输出节点标志（`GET /object_info`）。
    pub async fn object_info(&self) -> Result<Value, ComfyError> {
        self.get_json("/object_info", &[]).await
    }

    /// 提交 API 格式 graph，返回 `prompt_id`。
    ///
    /// 提交期校验失败（HTTP 400 + `node_errors`）映射为 [`ComfyError::SubmitRejected`]；
    /// 鉴权失败（HTTP 401）映射为 [`ComfyError::Unauthorized`]；
    /// 其余非 2xx（如 UI 格式直提的 500）映射为 [`ComfyError::Server`]。
    pub async fn submit(&self, graph: &Value) -> Result<String, ComfyError> {
        let payload = serde_json::json!({
            "prompt": graph,
            "client_id": uuid::Uuid::new_v4().to_string(),
        });
        let request = self
            .authed(self.http.post(self.url("/prompt")))
            .json(&payload);
        let value = Self::decode_json(request.send().await.map_err(ComfyError::from_transport)?)
            .await?;
        let prompt_id = value
            .get("prompt_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ComfyError::InvalidWorkflow(format!("实例响应缺少 prompt_id: {value}"))
            })?;
        Ok(prompt_id.to_string())
    }

    /// 查询执行历史；条目不存在（仍在排队/执行）返回 [`None`]。
    pub async fn history(&self, prompt_id: &str) -> Result<Option<Value>, ComfyError> {
        let value = self.get_json(&format!("/history/{prompt_id}"), &[]).await?;
        Ok(value.get(prompt_id).cloned())
    }

    /// 查询待处理队列剩余数（`GET /prompt` 的 `exec_info.queue_remaining`）。
    pub async fn queue_remaining(&self) -> Result<u64, ComfyError> {
        let value = self.get_json("/prompt", &[]).await?;
        Ok(parse_queue_remaining(&value))
    }

    /// 上传输入图片（`overwrite=true`），返回服务端文件名。
    pub async fn upload_image(
        &self,
        data: Vec<u8>,
        filename: &str,
    ) -> Result<UploadedImage, ComfyError> {
        let part = reqwest::multipart::Part::bytes(data).file_name(filename.to_string());
        let form = reqwest::multipart::Form::new().part("image", part);
        let request = self
            .authed(self.http.post(self.url("/upload/image")))
            .query(&[("overwrite", "true"), ("type", "input")])
            .multipart(form);
        let value =
            Self::decode_json(request.send().await.map_err(ComfyError::from_transport)?).await?;
        Ok(serde_json::from_value(value)?)
    }

    /// 下载产物文件字节（`GET /view`）。
    pub async fn download_view(&self, file: &OutputFile) -> Result<Vec<u8>, ComfyError> {
        let request = self.authed(self.http.get(self.url("/view"))).query(&[
            ("filename", file.filename.as_str()),
            ("subfolder", file.subfolder.as_str()),
            ("type", file.file_type.as_str()),
        ]);
        let response = request.send().await.map_err(ComfyError::from_transport)?;
        let status = response.status();
        if !status.is_success() {
            let url = response.url().to_string();
            let body = response.text().await.unwrap_or_default();
            return Err(Self::status_error(status.as_u16(), &body, &url));
        }
        Ok(response
            .bytes()
            .await
            .map_err(ComfyError::from_transport)?
            .to_vec())
    }

    // ---- 内部工具（供 crate 内 discovery 模块复用）----

    pub(crate) fn url(&self, path: &str) -> String {
        let base_url = &self.cfg.base_url;
        format!("{base_url}{path}")
    }

    pub(crate) fn authed(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.cfg.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    pub(crate) async fn get_json(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Value, ComfyError> {
        let request = self.authed(self.http.get(self.url(path))).query(query);
        Self::decode_json(request.send().await.map_err(ComfyError::from_transport)?).await
    }

    pub(crate) async fn decode_json(response: reqwest::Response) -> Result<Value, ComfyError> {
        let url = response.url().to_string();
        let status = response.status();
        let body = response.text().await.map_err(ComfyError::from_transport)?;
        if !status.is_success() {
            return Err(Self::status_error(status.as_u16(), &body, &url));
        }
        Ok(serde_json::from_str(&body)?)
    }

    /// HTTP 状态 → 领域错误：400 → [`ComfyError::SubmitRejected`]，
    /// 401 → [`ComfyError::Unauthorized`]（token 缺失/无效），其余 → [`ComfyError::Server`]。
    pub(crate) fn status_error(status: u16, body: &str, url: &str) -> ComfyError {
        match status {
            400 => ComfyError::SubmitRejected {
                details: format_node_errors(body),
            },
            401 => ComfyError::Unauthorized {
                url: url.to_string(),
            },
            _ => ComfyError::Server {
                status,
                body: truncate_body(body),
            },
        }
    }
}

/// 解析 `GET /prompt` 响应的 `exec_info.queue_remaining`；字段缺失/非法按 0。
fn parse_queue_remaining(value: &Value) -> u64 {
    value
        .get("exec_info")
        .and_then(|info| info.get("queue_remaining"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod queue_remaining_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_queue_remaining_from_exec_info() {
        let value = json!({"exec_info": {"queue_remaining": 3}});
        assert_eq!(parse_queue_remaining(&value), 3);
    }

    #[test]
    fn defaults_to_zero_on_missing_or_invalid() {
        assert_eq!(parse_queue_remaining(&json!({})), 0);
        assert_eq!(parse_queue_remaining(&json!({"exec_info": {}})), 0);
        assert_eq!(parse_queue_remaining(&json!({"exec_info": {"queue_remaining": -1}})), 0);
    }
}

/// 从 400 响应体提取 `node_errors` 为可读摘要。
fn format_node_errors(body: &str) -> String {
    let parsed: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return truncate_body(body),
    };
    let Some(errors) = parsed.get("node_errors").and_then(Value::as_object) else {
        return truncate_body(body);
    };
    let mut parts = Vec::new();
    for (node_id, node_error) in errors {
        let class_type = node_error
            .get("class_type")
            .and_then(Value::as_str)
            .unwrap_or("?");
        let empty: Vec<Value> = Vec::new();
        let items = node_error
            .get("errors")
            .and_then(Value::as_array)
            .unwrap_or(&empty);
        for item in items {
            let message = item
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            let details = item.get("details").and_then(Value::as_str).unwrap_or("");
            parts.push(format!(
                "节点 {node_id}({class_type}): {message} ({details})"
            ));
        }
    }
    if parts.is_empty() {
        return truncate_body(body);
    }
    parts.join("; ")
}

fn truncate_body(body: &str) -> String {
    if body.chars().count() <= 300 {
        return body.to_string();
    }
    let mut text: String = body.chars().take(300).collect();
    text.push_str("...");
    text
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
