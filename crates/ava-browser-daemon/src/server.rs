/**
 * Server - HTTP + WebSocket 路由
 *
 * HTTP 端点：
 *   GET  /ping        健康检查（Extension 探测 daemon 是否在线）
 *   GET  /status      查询状态
 *   GET  /shutdown    关闭 daemon（触发优雅退出）
 *   POST /command     提交命令给 Extension
 *
 * WebSocket 端点：
 *   /ext              Chrome Extension 连接
 */
use crate::bridge::{BrowserBridge, ExtConnection};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::sync::Arc;
use std::time::Instant;
use tower_http::cors::{Any, CorsLayer};

/// 控制端请求须携带的鉴权头。
const AUTH_HEADER: &str = "x-ava-daemon-token";

pub async fn run(host: &str, port: u16, token: &str) -> Result<(), String> {
    let bridge = Arc::new(BrowserBridge::new(120_000));

    // 创建关闭信号
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    bridge.set_shutdown_sender(shutdown_tx).await;

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let app = Router::new()
        .route("/ping", get(handle_ping))
        .route("/status", get(handle_status))
        .route("/shutdown", get(handle_shutdown))
        .route("/command", post(handle_command))
        .route("/ext", get(handle_ws_upgrade))
        .layer(cors)
        .with_state(AppState {
            bridge: bridge.clone(),
            token: token.to_string(),
        });

    let addr = format!("{host}:{port}");
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("Failed to bind {addr}: {e}"))?;

    println!("[ava-daemon] HTTP endpoint: http://{addr}");
    println!("[ava-daemon] WebSocket endpoint: ws://{addr}/ext");
    println!("[ava-daemon] Health check: GET http://{addr}/ping");
    println!("[ava-daemon] Command submit: POST http://{addr}/command");

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = shutdown_rx.await;
            println!("[ava-daemon] Shutting down...");
        })
        .await
        .map_err(|e| format!("Server error: {e}"))?;

    Ok(())
}

// ============================================================================
// HTTP Handlers
// ============================================================================

/// 共享状态：桥接实例 + 控制端鉴权 token。
#[derive(Clone)]
struct AppState {
    bridge: Arc<BrowserBridge>,
    token: String,
}

/// 校验请求是否携带正确的控制端 token；不通过返回 `None`。
fn authorized(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(AUTH_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(|v| v == expected)
        .unwrap_or(false)
}

/// GET /ping - 健康检查
async fn handle_ping() -> impl IntoResponse {
    Json(json!({
        "ok": true,
        "service": "ava-daemon",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

/// GET /status - 查询状态
async fn handle_status(State(state): State<AppState>) -> impl IntoResponse {
    let status = state.bridge.status().await;
    Json(json!({
        "ok": true,
        "port": 19826,
        "extensionConnected": status.extension_connected,
        "extensionVersion": status.extension_version,
        "pendingCommands": status.pending_commands,
        "daemonVersion": env!("CARGO_PKG_VERSION"),
    }))
}

/// GET /shutdown - 关闭 daemon（需鉴权）
async fn handle_shutdown(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !authorized(&headers, &state.token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "unauthorized" })),
        );
    }
    println!("[ava-daemon] Shutdown requested via HTTP");
    // 异步触发关闭
    let bridge = state.bridge;
    tokio::spawn(async move {
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
        bridge.shutdown().await;
    });
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "message": "Shutting down" })),
    )
}

/// POST /command - 提交命令给 Extension（需鉴权）
async fn handle_command(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<serde_json::Value>,
) -> impl IntoResponse {
    if !authorized(&headers, &state.token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "unauthorized" })),
        );
    }
    let action = req
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let params = req
        .get("params")
        .cloned()
        .unwrap_or(serde_json::Value::Object(serde_json::Map::new()));

    if action.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "Missing 'action' field",
                "errorCode": "INVALID_REQUEST"
            })),
        );
    }

    match state.bridge.send_command(&action, params).await {
        Ok(result) => {
            if result.ok {
                (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "data": result.data,
                    })),
                )
            } else {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({
                        "ok": false,
                        "error": result.error,
                        "errorCode": result.error_code,
                    })),
                )
            }
        }
        Err(error) => {
            let status = if error.contains("not connected") || error.contains("lost") {
                StatusCode::SERVICE_UNAVAILABLE
            } else if error.contains("timed out") {
                StatusCode::GATEWAY_TIMEOUT
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (
                status,
                Json(json!({
                    "ok": false,
                    "error": error,
                    "errorCode": "COMMAND_FAILED"
                })),
            )
        }
    }
}

// ============================================================================
// WebSocket Handler
// ============================================================================

/// GET /ext - WebSocket 升级
async fn handle_ws_upgrade(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws_connection(socket, state.bridge))
}

/// WebSocket 连接处理
async fn handle_ws_connection(socket: WebSocket, bridge: Arc<BrowserBridge>) {
    println!("[ava-daemon] Extension WebSocket connected");

    let (mut ws_sink, mut ws_stream) = socket.split();

    // 创建 mpsc channel 用于向扩展发送消息
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    // 先等待 hello 消息
    let hello_info = tokio::select! {
        msg = ws_stream.next() => {
            match msg {
                Some(Ok(Message::Text(text))) => {
                    match serde_json::from_str::<serde_json::Value>(&text) {
                        Ok(val) if val.get("type").and_then(|t| t.as_str()) == Some("hello") => {
                            let version = val.get("version").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
                            let context_id = val.get("contextId").and_then(|v| v.as_str()).unwrap_or("default").to_string();
                            Some((version, context_id))
                        }
                        _ => {
                            tracing::warn!("First message was not hello");
                            None
                        }
                    }
                }
                _ => None,
            }
        }
        _ = tokio::time::sleep(tokio::time::Duration::from_secs(10)) => {
            tracing::warn!("Extension did not send hello within 10s, disconnecting");
            None
        }
    };

    let (version, context_id) = match hello_info {
        Some(info) => info,
        None => {
            let _ = ws_sink.close().await;
            return;
        }
    };

    // 注册连接
    let conn = ExtConnection {
        sender: tx,
        version: version.clone(),
        context_id: context_id.clone(),
        connected_at: Instant::now(),
    };
    bridge.register_client(conn).await;

    // 任务：从 mpsc receiver 读取并发送到 WebSocket
    let send_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if msg == "__disconnect__" {
                break;
            }
            if ws_sink.send(Message::Text(msg.into())).await.is_err() {
                break;
            }
        }
    });

    // 任务：从 WebSocket 读取消息并处理
    let bridge_clone = bridge.clone();
    let recv_task = tokio::spawn(async move {
        while let Some(msg) = ws_stream.next().await {
            match msg {
                Ok(Message::Text(text)) => {
                    bridge_clone.handle_message(&text).await;
                }
                Ok(Message::Close(_)) => {
                    break;
                }
                Err(e) => {
                    tracing::error!("WebSocket error: {}", e);
                    break;
                }
                _ => {}
            }
        }
    });

    // 等待任一任务结束
    tokio::select! {
        _ = send_task => {},
        _ = recv_task => {},
    }

    // 清理
    bridge.disconnect_client().await;
    println!("[ava-daemon] Extension WebSocket disconnected");
}
