//! square-gw 代理端点（A4，方案 §3.6）：内置模型 OpenAI 兼容转发。
//!
//! harness（ava-providers `openai_compat`）以内置模型行 base_url
//! `http://127.0.0.1:{port}/square-gw/v1`（D11）发起 OpenAI 形状请求，Bearer
//! 为 ava 会话令牌（D9）。本模块：校验会话定位用户（与 login_guard 同源校验
//! API）→ 从分区密钥库收集 square JWT 候选（D10，`square:user_token:*`）→
//! 转发 square 顶层 `POST /v1/chat/completions`（Bearer <square JWT>，body
//! 原样）→ SSE/JSON **字节流原样透传（不解析帧，保持帧序）** → 按 D7 映射
//! 错误（401 候选耗尽 / 429 额度 / 连接失败）。
//!
//! 路由挂载于 `main.rs` 主链（受 `login_guard` 保护，不进公开白名单）。

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use ava_server::secrets::SecretStore;

use crate::routes::enterprise_auth::SQUARE_TOKEN_KEY_PREFIX;
use crate::SharedState;
use ava_server::middleware::Identity;

/// 转发客户端（模块内单例）：10s 连接超时；**读超时不设**——SSE 长流不能被
/// 总超时切断（方案 §3.6 要点）。
fn forward_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

// ---- POST /square-gw/v1/chat/completions ----

/// 内置模型 OpenAI 兼容代理。日志只记模型/流式/square 状态码/耗时，不记消息体。
#[tracing::instrument(
    name = "square_gw.chat_completions",
    skip_all,
    fields(
        model = body.get("model").and_then(serde_json::Value::as_str).unwrap_or("unknown"),
        stream = body.get("stream").and_then(serde_json::Value::as_bool).unwrap_or(false),
    )
)]
pub async fn chat_completions(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Response {
    let user = match state.auth.user_by_id(identity.uid()) {
        Ok(user) => user,
        Err(_) => return session_expired_envelope(),
    };
    // square base 来自企业登录写入的用户字段（`external_registry`）；本地账号
    // 不含该字段——候选为空时由转发核心统一落 D7 401 信封。
    let Some(base) = user.external_registry.filter(|s| !s.is_empty()) else {
        return session_expired_envelope();
    };
    let candidates = collect_square_tokens(&state.secrets, identity.partition(), identity.uid());
    forward_chat_completions(forward_client(), &base, &candidates, &body).await
}

/// ava 会话失效信封（非 D7 三类，前端走通用错误路径）。
fn session_expired_envelope() -> Response {
    d7_envelope(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "会话已失效，请重新登录",
    )
}

/// D10 凭据收集：分区密钥库 `square:user_token:*` 候选（当前用户键优先，
/// 通常 1 个；其余为多企业账号历史残留，401 时兜底切换）。std MutexGuard
/// `!Send`——本函数内完成全部同步访问后即返回，绝不跨 await 持有。
fn collect_square_tokens(
    secrets: &std::sync::Mutex<SecretStore>,
    partition: &ava_harness::transcript::UserPartition,
    user_id: &str,
) -> Vec<String> {
    let store = secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let primary = format!("{SQUARE_TOKEN_KEY_PREFIX}{user_id}");
    let mut out = Vec::new();
    if let Some(token) = store.get_in(partition, &primary) {
        out.push(token);
    }
    for key in store.keys_in(partition) {
        if key.starts_with(SQUARE_TOKEN_KEY_PREFIX) && key != primary {
            if let Some(token) = store.get_in(partition, &key) {
                out.push(token);
            }
        }
    }
    out
}

/// 转发核心（窄依赖，供单测直接驱动）：依次尝试候选 JWT——401 切换下一
/// 候选，候选耗尽 → D7 登录过期信封；429 → D7 额度信封（不切换候选）；连接
/// 失败/超时 → D7 不可用信封；其余状态原样透传。
async fn forward_chat_completions(
    client: &reqwest::Client,
    base: &str,
    candidates: &[String],
    body: &Value,
) -> Response {
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let url = format!("{}/v1/chat/completions", base.trim_end_matches('/'));
    let started = Instant::now();
    for candidate in candidates {
        let resp = match client
            .post(&url)
            .bearer_auth(candidate)
            .json(body)
            .send()
            .await
        {
            Ok(resp) => resp,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "square-gw 连接 square 失败"
                );
                return unavailable_envelope();
            }
        };
        let status = resp.status();
        if status == StatusCode::UNAUTHORIZED {
            continue; // 当前候选 JWT 失效 → 尝试下一候选
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            tracing::warn!(
                elapsed_ms = started.elapsed().as_millis() as u64,
                "square-gw 内置模型额度耗尽"
            );
            return d7_envelope(
                StatusCode::TOO_MANY_REQUESTS,
                "builtin_quota_exhausted",
                "内置模型额度已用尽，请联系企业管理员",
            );
        }
        return passthrough(resp, stream, started).await;
    }
    tracing::warn!("square-gw square JWT 候选全部失效（401）");
    d7_envelope(
        StatusCode::UNAUTHORIZED,
        "square_token_expired",
        "square 登录已过期，请重新登录企业账号",
    )
}

/// 原样透传：状态码 + JSON 字节 / SSE 字节流（不解析帧，保持帧序）+
/// `x-square-*` 响应头（积分余额等，Phase 1 网关回传，前端本期不消费）。
async fn passthrough(resp: reqwest::Response, stream: bool, started: Instant) -> Response {
    let status = resp.status();
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    // x-square-* 透传：clone 后再消费 resp，避免借用冲突。
    let extra: Vec<(HeaderName, HeaderValue)> = resp
        .headers()
        .iter()
        .filter(|(name, _)| name.as_str().starts_with("x-square-"))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    tracing::info!(
        square_status = status.as_u16(),
        stream,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "square-gw 转发完成"
    );
    let mut builder = Response::builder().status(status);
    for (name, value) in extra {
        builder = builder.header(name, value);
    }
    let built = if stream {
        let ct = content_type.unwrap_or_else(|| "text/event-stream".to_string());
        builder
            .header(CONTENT_TYPE, ct)
            .body(Body::from_stream(resp.bytes_stream()))
    } else {
        let ct = content_type.unwrap_or_else(|| "application/json".to_string());
        match resp.bytes().await {
            Ok(bytes) => builder.header(CONTENT_TYPE, ct).body(Body::from(bytes)),
            Err(err) => {
                tracing::warn!(error = %err, "square-gw 读取上游响应体失败");
                return unavailable_envelope();
            }
        }
    };
    match built {
        Ok(resp) => resp,
        Err(err) => {
            tracing::warn!(error = %err, "square-gw 透传响应构建失败");
            unavailable_envelope()
        }
    }
}

/// D7「内置模型服务暂不可用」信封（连接失败 / 读取失败 / 构建失败共用）。
fn unavailable_envelope() -> Response {
    d7_envelope(
        StatusCode::BAD_GATEWAY,
        "builtin_unavailable",
        "内置模型服务暂不可用，请稍后重试或切换本地模型",
    )
}

/// D7 错误信封：OpenAI 错误形状 `{"error":{"message","code","type"}}`；前端
/// F4 按 `code` 映射文案，`type` 对齐 OpenAI 语义（仅提示用）。
fn d7_envelope(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    let err_type = match status {
        StatusCode::UNAUTHORIZED => "invalid_request_error",
        StatusCode::TOO_MANY_REQUESTS => "insufficient_quota",
        _ => "api_error",
    };
    let body = json!({ "error": { "message": message, "code": code, "type": err_type } });
    (status, Json(body)).into_response()
}

#[cfg(test)]
#[path = "square_gw_tests.rs"]
mod tests;
