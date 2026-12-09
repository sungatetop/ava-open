//! 外部动作家族处理器：Http（模板变量 + 状态码分流）/ Error（主动抛错）。

use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use tracing::{info, warn};

use super::templates::{render_template, render_template_value};
use super::{NodeContext, NodeHandler};
use crate::orchestration::model::{ErrorNodeConfig, HttpNodeConfig};

// ---------------------------------------------------------------------------
// HTTP 节点：模板变量（{{input.field}}）+ reqwest 请求 + 状态码分流
// ---------------------------------------------------------------------------

/// HTTP 节点：合并 input 与 config（input 优先）→ 模板变量渲染 → reqwest
/// 请求；2xx 激活 `body` 出边、非 2xx 激活 `error` 出边（不抛错）。
pub(crate) struct HttpHandler;

impl NodeHandler for HttpHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config_val = ctx.config().await?;
            let config: HttpNodeConfig = match config_val {
                Some(v) => serde_json::from_value(v)
                    .map_err(|e| format!("Invalid HTTP node config: {e}"))?,
                None => HttpNodeConfig::default(),
            };

            // 合并 input 与 config（input 优先，允许上游覆盖配置）。
            let input_obj = if input.is_object() {
                input.clone()
            } else {
                serde_json::json!({ "input": input })
            };
            let url = input_obj
                .get("url")
                .and_then(|v| v.as_str())
                .map(String::from)
                .or(config.url)
                .ok_or("HTTP node missing 'url'")?;
            let method_str = input_obj
                .get("method")
                .and_then(|v| v.as_str())
                .or(config.method.as_deref())
                .unwrap_or("GET")
                .to_uppercase();
            let headers: std::collections::HashMap<String, String> =
                if let Some(h) = input_obj.get("headers") {
                    if h.is_object() {
                        serde_json::from_value(h.clone()).unwrap_or_default()
                    } else {
                        std::collections::HashMap::new()
                    }
                } else {
                    config.headers.clone().unwrap_or_default()
                };
            let body = input_obj.get("body").cloned().or(config.body.clone());
            let timeout_ms = input_obj
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .or(config.timeout_ms)
                .unwrap_or(30_000);

            // 模板变量替换。
            let url_resolved = render_template(&url, &input_obj);
            let body_resolved = body.map(|b| render_template_value(&b, &input_obj));

            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_millis(timeout_ms))
                .build()
                .map_err(|e| format!("HTTP client build failed: {e}"))?;
            let method = match method_str.as_str() {
                "GET" => reqwest::Method::GET,
                "POST" => reqwest::Method::POST,
                "PUT" => reqwest::Method::PUT,
                "DELETE" => reqwest::Method::DELETE,
                "PATCH" => reqwest::Method::PATCH,
                "HEAD" => reqwest::Method::HEAD,
                other => return Err(format!("Unsupported HTTP method: {other}")),
            };

            let mut req = client.request(method, &url_resolved);
            for (k, v) in &headers {
                req = req.header(k, v);
            }
            if let Some(b) = body_resolved {
                if b.is_object() || b.is_array() {
                    req = req.json(&b);
                } else if let Some(s) = b.as_str() {
                    req = req.body(s.to_string());
                } else {
                    req = req.body(b.to_string());
                }
            }

            info!(
                node_id = %ctx.node_id,
                method = %method_str,
                url = %url_resolved,
                "HTTP node sending request"
            );
            let resp = req
                .send()
                .await
                .map_err(|e| format!("HTTP request failed: {e}"))?;
            let status = resp.status().as_u16();
            let resp_headers: std::collections::HashMap<String, String> = resp
                .headers()
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
                .collect();
            let text = resp
                .text()
                .await
                .map_err(|e| format!("HTTP read body failed: {e}"))?;
            let body_out: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));

            // 状态码分流：2xx → body（成功），非 2xx → error（不抛错，由 error 出边接管）。
            let matched_port = if (200..300).contains(&status) {
                "body"
            } else {
                "error"
            };
            Ok(serde_json::json!({
                "status": status,
                "body": body_out,
                "error": body_out,
                "headers": serde_json::to_value(resp_headers).unwrap_or(Value::Null),
                "__matched_port": matched_port
            }))
        })
    }
}

// ---------------------------------------------------------------------------
// Error 节点：主动抛错触发 on_error 路由
// ---------------------------------------------------------------------------

/// 迭代开始子节点占位处理器：iteration_start 由迭代容器逐轮注入输出，不独立
/// 执行（对齐 Dify iteration-start）；被意外调度即 fail-fast，防止静默透传
/// 造成错误的变量池语义。
pub(crate) struct PendingHandler;

impl NodeHandler for PendingHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        _input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            Err(format!(
                "节点 {} 为迭代开始子节点，由迭代容器逐轮注入输出，不独立执行",
                ctx.node_id
            ))
        })
    }
}

/// Error 节点：主动抛错（message 支持模板变量），触发 on_error 路由。
pub(crate) struct ErrorHandler;

impl NodeHandler for ErrorHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config_val = ctx.config().await?;
            let config: ErrorNodeConfig = match config_val {
                Some(v) => serde_json::from_value(v)
                    .map_err(|e| format!("Invalid Error node config: {e}"))?,
                None => ErrorNodeConfig::default(),
            };
            let input_obj = if input.is_object() {
                input.clone()
            } else {
                serde_json::json!({ "input": input })
            };
            let message = input_obj
                .get("message")
                .and_then(|v| v.as_str())
                .map(String::from)
                .or(config.message)
                .unwrap_or_else(|| "Error node triggered".to_string());
            let message_resolved = render_template(&message, &input_obj);
            warn!(
                node_id = %ctx.node_id,
                message = %message_resolved,
                "Error node triggered, will route to on_error"
            );
            Err(message_resolved)
        })
    }
}
