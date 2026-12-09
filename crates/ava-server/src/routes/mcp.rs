//! MCP Server 管理端点。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use crate::SharedState;

pub async fn list_mcp_servers(State(state): State<SharedState>) -> Json<Value> {
    Json(json!({ "servers": state.mcp.list() }))
}

pub async fn create_mcp_server(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let config = body.get("config").cloned().unwrap_or_else(|| body.clone());
    state
        .mcp
        .put(&name, config)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "name": name })))
}

pub async fn update_mcp_server(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let updated = state
        .mcp
        .patch(&name, body)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    if !updated {
        return Err((StatusCode::NOT_FOUND, format!("unknown server: {name}")));
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn delete_mcp_server(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let removed = state
        .mcp
        .delete(&name)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !removed {
        return Err((StatusCode::NOT_FOUND, format!("unknown server: {name}")));
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn test_mcp_server(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Json<Value> {
    Json(state.mcp.test(&name).await)
}

pub async fn list_mcp_tools(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let tools = state
        .mcp
        .tools(&name)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "tools": tools })))
}

pub async fn disconnect_mcp(State(state): State<SharedState>) -> Json<Value> {
    state.mcp.disconnect().await;
    Json(json!({ "ok": true }))
}
