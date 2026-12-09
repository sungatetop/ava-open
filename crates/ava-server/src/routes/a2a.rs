//! A2A 跨实例协作端点。
//!
//! - `/.well-known/agent-card.json`：标准 AgentCard 发现（main.rs 挂载）。
//! - `/a2a`：A2A v1.0 JSON-RPC 端点，由 ava-a2a 的 `jsonrpc_router` 装配（main.rs nest）。
//! - `/v1/a2a/discover`、`/v1/a2a/delegate`：前端代理端点（浏览器跨域受限，需后端代理）。

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::SharedState;

/// 返回本实例的标准 AgentCard（v1.0 能力发现）。
pub async fn agent_card(State(state): State<SharedState>) -> Json<Value> {
    let card = state.a2a_handler.agent_card();
    Json(serde_json::to_value(card).unwrap_or(json!({})))
}

/// JWKS 公钥分发（`/.well-known/jwks.json`，阶段 6 P2 补充）：webhook JWT 的
/// 验签方经此取 Ed25519 公钥（与卡签名同一密钥对）。JWKS 为公开密钥材料，
/// 挂载在 Bearer 认证之外（验签方无令牌）。
pub async fn a2a_jwks(State(state): State<SharedState>) -> Response {
    match state.a2a_handler.jwks() {
        Some(jwks) => Json(jwks).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// 发现远程 A2A 实例的 AgentCard。
///
/// POST /v1/a2a/discover：body `{ "card_url": "<well-known 或任意 AgentCard URL>" }`。
/// 通过后端 A2A 客户端抓取卡片（浏览器跨域受限，需后端代理）。
pub async fn a2a_discover(Json(body): Json<Value>) -> Result<Json<Value>, (StatusCode, String)> {
    let card_url = body
        .get("card_url")
        .and_then(Value::as_str)
        .ok_or((StatusCode::BAD_REQUEST, "missing string 'card_url'".into()))?;
    let client = ava_a2a::A2aClient::new(None);
    let card = client
        .fetch_agent_card(card_url)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("discover failed: {e}")))?;
    // 标准卡片：主接口（supportedInterfaces[0]）即 JSON-RPC 端点。
    let endpoint = card.url().to_string();
    Ok(Json(json!({
        "card": serde_json::to_value(&card).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
        "endpoint": endpoint,
    })))
}

/// 委派任务到远程 A2A 实例并同步等待完成。
///
/// POST /v1/a2a/delegate：body
/// `{ "endpoint": "<远程 /a2a>", "text": "<任务文本>", "session_id"?: str }`。
/// 内部使用 `SendMessage`（阻塞至任务落地），返回最终任务（含结果文本）。
pub async fn a2a_delegate(Json(body): Json<Value>) -> Result<Json<Value>, (StatusCode, String)> {
    let endpoint = body
        .get("endpoint")
        .and_then(Value::as_str)
        .ok_or((StatusCode::BAD_REQUEST, "missing string 'endpoint'".into()))?;
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .ok_or((StatusCode::BAD_REQUEST, "missing string 'text'".into()))?;
    let session_id = body
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::to_string);

    // 出站令牌：AVA_A2A_TOKEN 共享令牌模式（对端开启入站校验时必带，未配置则不带头）。
    let token = std::env::var("AVA_A2A_TOKEN")
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let client = ava_a2a::A2aClient::new(token);
    let message = ava_a2a::Message::user_text(text.to_string(), uuid::Uuid::new_v4().to_string());
    let task = client
        .send_message(endpoint, message, session_id, None, None)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("delegate failed: {e}")))?;
    let result_text = ava_a2a::result_text(&task);
    Ok(Json(json!({
        "task": serde_json::to_value(&task).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
        "result": result_text,
        "state": task.status.state,
    })))
}

/// 把本实例注册到 ava_square 广场。
///
/// POST /v1/a2a/square/register：body
/// `{ "registry_url": "<广场地址>", "port": <本实例 A2A 端口>, "token"?: str }`。
/// 使用持久化 `instance_id` 作为广场注册 id，携带本实例 AgentCard。
pub async fn a2a_square_register(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let registry_url = body
        .get("registry_url")
        .and_then(Value::as_str)
        .ok_or((
            StatusCode::BAD_REQUEST,
            "missing string 'registry_url'".into(),
        ))?
        .trim_end_matches('/')
        .to_string();
    let port = body.get("port").and_then(Value::as_u64).unwrap_or(8765);
    // 广场注册令牌：优先取请求体 `token`，未携带时回退广场配置
    // （`square.agent_token` / env `AVA_SQUARE_AGENT_TOKEN`）——广场侧注册面强制校验。
    let token = body
        .get("token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| ava_server::app_settings::square_agent_token(&state.data_dir));

    let card = state.a2a_handler.agent_card();
    let instance_id = state.a2a_handler.instance_id().to_string();
    let payload = json!({
        "id": instance_id,
        "card": serde_json::to_value(&card).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
        "port": port,
    });

    let client = reqwest::Client::new();
    let req = client
        .post(format!("{registry_url}/square/v1/register"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&payload);
    let resp = req.send().await.map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            format!("square register failed: {e}"),
        )
    })?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_else(|_| String::new());
    if !status.is_success() {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("square register http {status}: {text}"),
        ));
    }
    let parsed: Value = serde_json::from_str(&text).unwrap_or(json!({ "raw": text }));
    Ok(Json(parsed))
}

/// 从 ava_square 广场拉取已注册实例列表（支持分页透传）。
///
/// GET /v1/a2a/square/peers?registry=<广场地址>&limit=<n>&offset=<n>
pub async fn a2a_square_peers(
    State(state): State<SharedState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let registry_url = params
        .get("registry")
        .cloned()
        .or_else(|| {
            state
                .app_settings
                .all()
                .get("square")
                .and_then(|s| s.get("registry_url"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .ok_or((
            StatusCode::BAD_REQUEST,
            "missing 'registry' query param".into(),
        ))?
        .trim_end_matches('/')
        .to_string();

    // 透传分页参数（可选）。
    let mut query_pairs: Vec<String> = Vec::new();
    for key in ["limit", "offset"] {
        if let Some(v) = params.get(key) {
            query_pairs.push(format!("{key}={v}"));
        }
    }
    let mut url = format!("{registry_url}/square/v1/peers");
    if !query_pairs.is_empty() {
        url.push('?');
        url.push_str(&query_pairs.join("&"));
    }

    let client = reqwest::Client::new();
    // 广场发现面要求注册令牌（与注册/心跳同一令牌）。
    let token = ava_server::app_settings::square_agent_token(&state.data_dir);
    let resp = client
        .get(url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("square peers failed: {e}")))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_else(|_| String::new());
    if !status.is_success() {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("square peers http {status}: {text}"),
        ));
    }
    let parsed: Value = serde_json::from_str(&text).unwrap_or(json!({ "raw": text }));
    Ok(Json(parsed))
}
