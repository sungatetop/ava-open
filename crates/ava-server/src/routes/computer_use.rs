//! Computer Use 设置端点（开关读写）。

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_server::middleware::Identity;

use crate::SharedState;

/// GET /v1/computer-use/settings：读取开关状态。
pub async fn get_settings(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    Json(json!({ "enabled": state.computer_use.enabled_in(identity.partition()) }))
}

/// PUT /v1/computer-use/settings：写入开关状态。
pub async fn put_settings(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let enabled = body
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or((StatusCode::BAD_REQUEST, "missing boolean 'enabled'".into()))?;
    let enabled = state
        .computer_use
        .set_enabled_in(identity.partition(), enabled)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "enabled": enabled })))
}
