//! `square_gateway_client` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 内存 axum 服务模拟 square 网关端点，覆盖：D3 契约字段解析（含缺省字段）、
//! Bearer 传递、非 200 错误传播（状态码 + 响应体前缀）、超时错误。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::get;
use axum::Json;
use serde_json::{json, Value};

use super::SquareGatewayClient;

/// 请求捕获（路径 + Authorization 头）。
type Capture = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// 启动内存 mock square 网关（监听 127.0.0.1 随机端口），返回 base 与请求捕获。
async fn spawn_mock(routes: axum::Router) -> (String, Capture) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits: Capture = Arc::new(Mutex::new(Vec::new()));
    let hits_for_log = Arc::clone(&hits);
    let app = axum::Router::new()
        .merge(routes)
        .layer(axum::middleware::from_fn(
            move |req: axum::http::Request<axum::body::Body>, next: axum::middleware::Next| {
                let hits = Arc::clone(&hits_for_log);
                async move {
                    let auth = req
                        .headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    hits.lock().unwrap().push((req.uri().to_string(), auth));
                    next.run(req).await
                }
            },
        ));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, hits)
}

/// D3 契约样例（square REST 信封 `{status, data}`）：一条全字段条目 + 一条仅必填字段条目。
fn contract_body() -> Value {
    json!({
        "status": "success",
        "data": {
            "models": [
                {
                    "id": "Qwen3.8-27B", "kind": "chat", "display_name": "Qwen3.8（27B）",
                    "description": "企业内置对话模型", "reasoning": true,
                    "capabilities": {"max_tool_rounds": 20},
                    "context_window": 131072, "protocol": "openai",
                    "credit_ratio": {"input": 1.0, "output": 4.0},
                    "input_modalities": ["text", "image"], "output_modalities": ["text"]
                },
                {"id": "Emb-1", "kind": "embedding", "display_name": "向量模型"}
            ],
            "default_model_id": "Qwen3.8-27B"
        }
    })
}

#[tokio::test]
async fn parses_contract_fields_and_carries_bearer() {
    let (base, hits) = spawn_mock(axum::Router::new().route(
        "/square/v1/gateway/my/models",
        get(|| async { Json(contract_body()) }),
    ))
    .await;
    let (models, default_id) = SquareGatewayClient::new(&base)
        .unwrap()
        .fetch_my_models("sq-jwt")
        .await
        .unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "Qwen3.8-27B");
    assert_eq!(models[0].kind, "chat");
    assert_eq!(models[0].display_name, "Qwen3.8（27B）");
    assert_eq!(models[0].description.as_deref(), Some("企业内置对话模型"));
    assert_eq!(models[0].reasoning, Some(true));
    assert_eq!(models[0].context_window, Some(131072));
    assert_eq!(models[0].protocol.as_deref(), Some("openai"));
    assert_eq!(models[0].credit_ratio.as_ref().unwrap()["output"], 4.0);
    assert_eq!(
        models[0].input_modalities.as_ref().unwrap(),
        &["text".to_string(), "image".to_string()]
    );
    // 仅必填字段条目：可选字段取缺省值。
    assert_eq!(models[1].kind, "embedding");
    assert_eq!(models[1].description, None);
    assert_eq!(models[1].reasoning, None);
    assert!(models[1].capabilities.is_null());
    assert_eq!(models[1].context_window, None);
    assert_eq!(models[1].protocol, None);
    assert_eq!(default_id.as_deref(), Some("Qwen3.8-27B"));
    // 请求路径与 Bearer 载体校验。
    let hits = hits.lock().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0, "/square/v1/gateway/my/models");
    assert_eq!(hits[0].1.as_deref(), Some("Bearer sq-jwt"));
}

#[tokio::test]
async fn missing_default_model_id_defaults_to_none() {
    let (base, _hits) = spawn_mock(axum::Router::new().route(
        "/square/v1/gateway/my/models",
        get(|| async { Json(json!({"status": "success", "data": {"models": []}})) }),
    ))
    .await;
    let (models, default_id) = SquareGatewayClient::new(&base)
        .unwrap()
        .fetch_my_models("jwt")
        .await
        .unwrap();
    assert!(models.is_empty());
    assert_eq!(default_id, None);
}

#[tokio::test]
async fn non_200_propagates_status_and_body_snippet() {
    let (base, _hits) = spawn_mock(axum::Router::new().route(
        "/square/v1/gateway/my/models",
        get(|| async { (axum::http::StatusCode::UNAUTHORIZED, "token expired detail") }),
    ))
    .await;
    let err = SquareGatewayClient::new(&base)
        .unwrap()
        .fetch_my_models("stale")
        .await
        .unwrap_err();
    assert!(err.contains("401"), "应包含状态码: {err}");
    assert!(
        err.contains("token expired detail"),
        "应包含响应体前缀: {err}"
    );
}

#[tokio::test]
async fn status_error_envelope_is_reported() {
    // square err() 形状：HTTP 恒 200，`{status:"error", message}`。
    let (base, _hits) = spawn_mock(axum::Router::new().route(
        "/square/v1/gateway/my/models",
        get(|| async {
            Json(json!({"status": "error", "message": "登录已过期，请重新登录"}))
        }),
    ))
    .await;
    let err = SquareGatewayClient::new(&base)
        .unwrap()
        .fetch_my_models("stale")
        .await
        .unwrap_err();
    assert!(
        err.contains("登录已过期，请重新登录"),
        "应透出 square message: {err}"
    );
}

#[tokio::test]
async fn missing_data_is_parse_error() {
    let (base, _hits) = spawn_mock(axum::Router::new().route(
        "/square/v1/gateway/my/models",
        get(|| async { Json(json!({"status": "success"})) }),
    ))
    .await;
    let err = SquareGatewayClient::new(&base)
        .unwrap()
        .fetch_my_models("jwt")
        .await
        .unwrap_err();
    assert!(err.contains("缺少 data 字段"), "应报缺 data: {err}");
}

#[tokio::test]
async fn timeout_maps_to_error() {
    let (base, _hits) = spawn_mock(axum::Router::new().route(
        "/square/v1/gateway/my/models",
        get(|| async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            Json(contract_body())
        }),
    ))
    .await;
    // with_timeout 为模块私有构造，测试经兄弟模块可访问父模块私有项。
    let client = tests_helpers::client_with_timeout(&base, 1);
    let err = client.fetch_my_models("jwt").await.unwrap_err();
    assert!(
        err.contains("无法连接企业广场"),
        "超时应归一为连接失败文案: {err}"
    );
}

/// 测试专用小助手：以自定义超时构建客户端（避免测试等待 10 秒总超时）。
mod tests_helpers {
    pub fn client_with_timeout(base: &str, secs: u64) -> super::SquareGatewayClient {
        super::SquareGatewayClient::with_timeout(base, secs).unwrap()
    }
}
