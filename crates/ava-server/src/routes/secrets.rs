//! 密钥存储端点。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use crate::SharedState;

pub async fn list_secrets(State(state): State<SharedState>) -> Json<Value> {
    let partition = state.seat.partition_or_public(&state.data_dir);
    let keys: Vec<String> = state
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .keys_in(&partition);
    Json(json!({ "keys": keys }))
}

pub async fn set_secret(
    State(state): State<SharedState>,
    Path(key): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let value = body
        .get("value")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing value".into()))?;
    let partition = state.seat.partition_or_public(&state.data_dir);
    state
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .set_in(&partition, &key, value)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn delete_secret(
    State(state): State<SharedState>,
    Path(key): Path<String>,
) -> Json<Value> {
    let partition = state.seat.partition_or_public(&state.data_dir);
    state
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove_in(&partition, &key)
        .map_err(|e| eprintln!("delete secret: {e}"))
        .ok();
    Json(json!({ "ok": true }))
}
