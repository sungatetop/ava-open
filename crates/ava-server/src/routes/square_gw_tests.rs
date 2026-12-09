//! square_gw 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖 D7 错误映射三态（401 候选耗尽 / 429 / 连接失败）、候选 failover、
//! 非流式 JSON 透传与 SSE 字节流透传（帧序保持）。真实 square 二进制链路
//! 由 e2e（A7 `builtin_proxy_stream_e2e`）覆盖。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::{forward_chat_completions, forward_client};

/// mock square 的请求台账（认证头 / 模型 / 命中次数）。
#[derive(Default, Clone)]
struct MockLog {
    hits: Arc<AtomicUsize>,
    auth: Arc<Mutex<Vec<String>>>,
    models: Arc<Mutex<Vec<String>>>,
}

impl MockLog {
    fn record(&self, headers: &HeaderMap, body: Option<&Value>) {
        self.hits.fetch_add(1, Ordering::SeqCst);
        if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
            self.auth.lock().unwrap().push(auth.to_string());
        }
        if let Some(model) = body.and_then(|b| b.get("model")).and_then(Value::as_str) {
            self.models.lock().unwrap().push(model.to_string());
        }
    }
}

/// 启动内存 mock square（随机端口），返回 base。
async fn spawn_mock(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

fn header(resp: &Response, name: &str) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

async fn body_string(resp: Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn non_stream_json_passthrough() {
    let log = MockLog::default();
    let payload = json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "choices": [
            {"index": 0, "message": {"role": "assistant", "content": "你好"}, "finish_reason": "stop"}
        ],
        "usage": {"prompt_tokens": 5, "completion_tokens": 7, "total_tokens": 12}
    });
    let log2 = log.clone();
    let expected = payload.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let log = log2.clone();
            let expected = expected.clone();
            async move {
                log.record(&headers, Some(&body));
                let mut resp = (axum::http::StatusCode::OK, Json(expected)).into_response();
                resp.headers_mut()
                    .insert("x-square-credits-remaining", "42".parse().unwrap());
                resp
            }
        }),
    );
    let base = spawn_mock(app).await;
    let req = json!({
        "model": "square:Qwen3.8-27B",
        "stream": false,
        "messages": [{"role": "user", "content": "hi"}]
    });
    let resp =
        forward_chat_completions(forward_client(), &base, &["jwt-a".to_string()], &req).await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    assert_eq!(
        header(&resp, "content-type").as_deref(),
        Some("application/json")
    );
    // x-square-* 响应头透传（积分余额等）。
    assert_eq!(
        header(&resp, "x-square-credits-remaining").as_deref(),
        Some("42")
    );
    // body 原样透传（整体对象相等断言）。
    let echoed: Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(echoed, payload);
    assert_eq!(log.hits.load(Ordering::SeqCst), 1);
    assert_eq!(log.auth.lock().unwrap().as_slice(), ["Bearer jwt-a"]);
    assert_eq!(
        log.models.lock().unwrap().as_slice(),
        ["square:Qwen3.8-27B"]
    );
}

#[tokio::test]
async fn unauthorized_candidate_fails_over_to_next() {
    let log = MockLog::default();
    let log2 = log.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let log = log2.clone();
            async move {
                log.record(&headers, Some(&body));
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth == "Bearer jwt-good" {
                    (
                        axum::http::StatusCode::OK,
                        Json(json!({"choices": [{"message": {"content": "ok"}}]})),
                    )
                        .into_response()
                } else {
                    (
                        axum::http::StatusCode::UNAUTHORIZED,
                        Json(json!({"error": "jwt rejected"})),
                    )
                        .into_response()
                }
            }
        }),
    );
    let base = spawn_mock(app).await;
    let req = json!({"model": "square:M", "stream": false});
    let candidates = ["jwt-expired".to_string(), "jwt-good".to_string()];
    let resp = forward_chat_completions(forward_client(), &base, &candidates, &req).await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    assert_eq!(log.hits.load(Ordering::SeqCst), 2);
    assert_eq!(
        log.auth.lock().unwrap().as_slice(),
        ["Bearer jwt-expired", "Bearer jwt-good"]
    );
}

#[tokio::test]
async fn all_candidates_exhausted_maps_to_token_expired() {
    let log = MockLog::default();
    let log2 = log.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let log = log2.clone();
            async move {
                log.record(&headers, Some(&body));
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    Json(json!({"status": "error", "message": "token expired"})),
                )
                    .into_response()
            }
        }),
    );
    let base = spawn_mock(app).await;
    let req = json!({"model": "square:M", "stream": false});
    let candidates = ["jwt-1".to_string(), "jwt-2".to_string()];
    let resp = forward_chat_completions(forward_client(), &base, &candidates, &req).await;
    assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    let echoed: Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(
        echoed,
        json!({"error": {"message": "square 登录已过期，请重新登录企业账号", "code": "square_token_expired", "type": "invalid_request_error"}})
    );
    assert_eq!(log.hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn empty_candidates_maps_to_token_expired_without_call() {
    // 无 square JWT 候选（本地账号 / 密钥缺失）：直接 D7 信封，不发起转发。
    let resp = forward_chat_completions(
        forward_client(),
        "http://127.0.0.1:9",
        &[],
        &json!({"model": "square:M", "stream": false}),
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    let echoed: Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(echoed["error"]["code"], "square_token_expired");
}

#[tokio::test]
async fn quota_exhausted_maps_without_failover() {
    let log = MockLog::default();
    let log2 = log.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let log = log2.clone();
            async move {
                log.record(&headers, Some(&body));
                (
                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({"status": "error", "message": "quota exceeded"})),
                )
                    .into_response()
            }
        }),
    );
    let base = spawn_mock(app).await;
    let req = json!({"model": "square:M", "stream": false});
    let candidates = ["jwt-1".to_string(), "jwt-2".to_string()];
    let resp = forward_chat_completions(forward_client(), &base, &candidates, &req).await;
    assert_eq!(resp.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
    let echoed: Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(
        echoed,
        json!({"error": {"message": "内置模型额度已用尽，请联系企业管理员", "code": "builtin_quota_exhausted", "type": "insufficient_quota"}})
    );
    // 429 属额度语义，不切换候选。
    assert_eq!(log.hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn connection_failure_maps_to_unavailable() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener); // 端口不再监听 → 连接拒绝
    let req = json!({"model": "square:M", "stream": false});
    let resp = forward_chat_completions(forward_client(), &base, &["jwt".to_string()], &req).await;
    assert_eq!(resp.status(), axum::http::StatusCode::BAD_GATEWAY);
    let echoed: Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(
        echoed,
        json!({"error": {"message": "内置模型服务暂不可用，请稍后重试或切换本地模型", "code": "builtin_unavailable", "type": "api_error"}})
    );
}

#[tokio::test]
async fn stream_passthrough_forwards_sse_bytes() {
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\ndata: [DONE]\n\n";
    let log = MockLog::default();
    let log2 = log.clone();
    let sse2 = sse.to_string();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap| {
            let log = log2.clone();
            let sse = sse2.clone();
            async move {
                log.record(&headers, None);
                let mut resp = (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    sse,
                )
                    .into_response();
                resp.headers_mut()
                    .insert("x-square-request-id", "req-9".parse().unwrap());
                resp
            }
        }),
    );
    let base = spawn_mock(app).await;
    let req = json!({"model": "square:Qwen3.8-27B", "stream": true});
    let resp =
        forward_chat_completions(forward_client(), &base, &["jwt-a".to_string()], &req).await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    assert_eq!(
        header(&resp, "content-type").as_deref(),
        Some("text/event-stream")
    );
    assert_eq!(
        header(&resp, "x-square-request-id").as_deref(),
        Some("req-9")
    );
    // SSE 字节流原样透传（帧序与分帧不变）。
    assert_eq!(body_string(resp).await, sse);
}
