//! ComfyUI 连接端点（设计文档 §5，`/v1/comfy/*` 八端点）。
//!
//! - 连接配置（GET/PUT）与连接测试（POST test）不要求已启用——前端须先读写
//!   配置并测试可达后才能开启；
//! - 其余工作流端点在 `comfy.enabled=false` 时一律 `409`（设计 §4.1）。
//!
//! 错误映射：`Connection/Unauthorized/Server/Execution → 502`、`Timeout → 504`、
//! `SubmitRejected/InvalidWorkflow/InvalidParams → 400`（原样透出摘要与可操作指引）、
//! `Io/Json → 500`。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::Value;

use ava_comfy::ComfyError;

use crate::SharedState;

/// `ComfyError` → HTTP（状态码 + 错误摘要）。
fn comfy_err(e: ComfyError) -> (StatusCode, String) {
    let status = match &e {
        ComfyError::Connection { .. }
        | ComfyError::Unauthorized { .. }
        | ComfyError::Server { .. }
        | ComfyError::Execution { .. } => StatusCode::BAD_GATEWAY,
        ComfyError::Timeout { .. } => StatusCode::GATEWAY_TIMEOUT,
        ComfyError::SubmitRejected { .. }
        | ComfyError::InvalidWorkflow(_)
        | ComfyError::InvalidParams(_) => StatusCode::BAD_REQUEST,
        ComfyError::Io(_) | ComfyError::Json(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, e.to_string())
}

/// `comfy.enabled=false` 门禁（设计 §4.1：其余端点 409）。
fn require_enabled(state: &SharedState) -> Result<(), (StatusCode, String)> {
    if state.comfy.enabled() {
        Ok(())
    } else {
        Err((
            StatusCode::CONFLICT,
            "ComfyUI 连接未启用（设置 → ComfyUI 连接）".into(),
        ))
    }
}

/// GET /v1/comfy/connection：连接配置（`{enabled, base_url, has_token}`）。
pub async fn get_comfy_connection(State(state): State<SharedState>) -> Json<Value> {
    Json(state.comfy.connection())
}

/// PUT /v1/comfy/connection：更新连接配置（token 走 secrets，`__masked__` 保持）。
pub async fn put_comfy_connection(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .comfy
        .update_connection(&body)
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))
}

/// POST /v1/comfy/connection/test：探测实例（`{ok, version, device?}`），允许未启用时测试。
pub async fn test_comfy_connection(
    State(state): State<SharedState>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .comfy
        .test_connection()
        .await
        .map(Json)
        .map_err(comfy_err)
}

/// GET /v1/comfy/workflows：工作流清单（含启用表与参数目录）。
pub async fn list_comfy_workflows(
    State(state): State<SharedState>,
) -> Result<Json<Value>, (StatusCode, String)> {
    require_enabled(&state)?;
    state
        .comfy
        .list_workflows()
        .await
        .map(Json)
        .map_err(comfy_err)
}

/// POST /v1/comfy/workflows/refresh：从实例重新导入工作流库（不动启用表）。
pub async fn refresh_comfy_workflows(
    State(state): State<SharedState>,
) -> Result<Json<Value>, (StatusCode, String)> {
    require_enabled(&state)?;
    state
        .comfy
        .refresh_from_instance()
        .await
        .map(Json)
        .map_err(comfy_err)
}

/// PATCH /v1/comfy/workflows/{name}：更新工具启用表（`{enabled_as_tool}`）。
pub async fn update_comfy_workflow(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    require_enabled(&state)?;
    let enabled = body
        .get("enabled_as_tool")
        .and_then(Value::as_bool)
        .ok_or((
            StatusCode::BAD_REQUEST,
            "missing bool 'enabled_as_tool'".into(),
        ))?;
    state
        .comfy
        .set_tool_enabled(&name, enabled)
        .map_err(comfy_err)?;
    Ok(Json(
        serde_json::json!({ "name": name, "enabled_as_tool": enabled }),
    ))
}

/// DELETE /v1/comfy/workflows/{name}：删本地文件 + 启用表项。
pub async fn delete_comfy_workflow(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    require_enabled(&state)?;
    state.comfy.delete_workflow(&name).map_err(comfy_err)?;
    Ok(Json(serde_json::json!({ "deleted": name })))
}

/// POST /v1/comfy/workflows/{name}/run：执行工作流（设置页「运行测试」）。
pub async fn run_comfy_workflow(
    State(state): State<SharedState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    require_enabled(&state)?;
    state
        .comfy
        .run(&name, &body)
        .await
        .map(Json)
        .map_err(comfy_err)
}
