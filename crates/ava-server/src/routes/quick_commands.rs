//! 快捷指令端点：用户自定义斜杠指令 + 提示词模板的 CRUD。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_server::quick_commands::QuickCommandInput;

use crate::SharedState;

/// GET /v1/quick-commands：列出全部快捷指令（含停用项，前端自行过滤）。
pub async fn list_quick_commands(State(state): State<SharedState>) -> Json<Value> {
    Json(serde_json::to_value(state.quick_commands.list()).unwrap_or(json!([])))
}

/// POST /v1/quick-commands：创建快捷指令。
pub async fn create_quick_command(
    State(state): State<SharedState>,
    Json(input): Json<QuickCommandInput>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let cmd = state.quick_commands.create(input).map_err(|e| {
        let code = if e.contains("已存在") {
            StatusCode::CONFLICT
        } else {
            StatusCode::BAD_REQUEST
        };
        (code, e)
    })?;
    Ok(Json(serde_json::to_value(&cmd).unwrap_or(json!({}))))
}

/// PATCH /v1/quick-commands/{id}：更新快捷指令（含启停）。
pub async fn update_quick_command(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    Json(input): Json<QuickCommandInput>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let cmd = state.quick_commands.update(&id, input).map_err(|e| {
        let code = if e.contains("未知快捷指令") {
            StatusCode::NOT_FOUND
        } else if e.contains("已存在") {
            StatusCode::CONFLICT
        } else {
            StatusCode::BAD_REQUEST
        };
        (code, e)
    })?;
    Ok(Json(serde_json::to_value(&cmd).unwrap_or(json!({}))))
}

/// DELETE /v1/quick-commands/{id}：删除快捷指令。
pub async fn delete_quick_command(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let removed = state
        .quick_commands
        .delete(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !removed {
        return Err((StatusCode::NOT_FOUND, format!("未知快捷指令: {id}")));
    }
    Ok(Json(json!({ "ok": true })))
}
