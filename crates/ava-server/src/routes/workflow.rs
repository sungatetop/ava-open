//! 工作流 HTTP/WS 端点（与 orchestration 端点相互独立）。
//!
//! - `POST /v1/workflow/runs`：启动（body：`program` 内联程序 或 `named` 命名工作流，
//!   可选 `args` / `resume_from`），立即返回运行态。
//! - `GET /v1/workflow/runs`：run 列表（当前激活工作区，内存 + 磁盘水合）。
//! - `GET /v1/workflow/runs/{id}`：run 详情（内存优先，回退磁盘 `state.json`）。
//! - `POST /v1/workflow/runs/{id}/kill`：终止运行中的 run。
//! - `POST /v1/workflow/runs/{id}/resume`：断点重放（journal 命中的调用不再 live 执行）。
//! - `GET /v1/workflow/named`：列出 `<workspace>/.ava/workflows/*.json`。
//! - `WS /ws/workflow/{id}`：`WorkflowEvent` 实时流（连接建立先发 RunState 快照）。

use std::path::PathBuf;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_workflow::WorkflowProgram;

use crate::SharedState;

/// 读取当前激活工作区（run 存储与命名工作流按工作区隔离）。
async fn active_ws(state: &SharedState) -> PathBuf {
    state
        .active_workspace()
        .await
        .map(PathBuf::from)
        .unwrap_or_else(|| state.workspace_root.clone())
}

/// POST /v1/workflow/runs：启动工作流 run（后台执行，进度走 WS）。
pub async fn create_workflow_run(
    State(state): State<SharedState>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let args = body.get("args").cloned().unwrap_or_else(|| json!({}));
    let resume_from = body
        .get("resume_from")
        .and_then(Value::as_str)
        .map(String::from);
    let ws = active_ws(&state).await;
    let program: WorkflowProgram = if let Some(program) = body.get("program") {
        serde_json::from_value(program.clone())
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid program: {e}")))?
    } else if let Some(named) = body.get("named").and_then(Value::as_str) {
        ava_server::workflow::WorkflowService::load_named(&ws, named)
            .map_err(|e| (StatusCode::NOT_FOUND, e))?
    } else {
        return Err((
            StatusCode::BAD_REQUEST,
            "missing `program` or `named`".to_string(),
        ));
    };
    let run = state
        .workflow
        .launch(&ws, program, args, resume_from)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::to_value(&run).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// GET /v1/workflow/runs：列出当前工作区的 run（含终态磁盘水合）。
pub async fn list_workflow_runs(
    State(state): State<SharedState>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let ws = active_ws(&state).await;
    let runs = state.workflow.list(&ws);
    Ok(Json(serde_json::to_value(runs).unwrap_or(json!([]))))
}

/// GET /v1/workflow/runs/{id}：run 详情。
pub async fn get_workflow_run(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let ws = active_ws(&state).await;
    let run = state
        .workflow
        .get(&ws, &id)
        .ok_or((StatusCode::NOT_FOUND, format!("run `{id}` not found")))?;
    Ok(Json(serde_json::to_value(&run).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// POST /v1/workflow/runs/{id}/kill：终止运行中的 run。
pub async fn kill_workflow_run(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    state
        .workflow
        .kill(&id)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/workflow/runs/{id}/resume：断点重放。
pub async fn resume_workflow_run(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let args = body.and_then(|Json(v)| v.get("args").cloned());
    let ws = active_ws(&state).await;
    let run = state
        .workflow
        .resume(&ws, &id, args)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::to_value(&run).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// GET /v1/workflow/named：列出工作区命名工作流。
pub async fn list_named_workflows(
    State(state): State<SharedState>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let ws = active_ws(&state).await;
    let named = ava_server::workflow::WorkflowService::list_named(&ws);
    Ok(Json(serde_json::to_value(named).unwrap_or(json!([]))))
}

/// GET /ws/workflow/{id}：run 事件 WS 推送升级。
pub async fn workflow_ws_upgrade(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    ws: axum::extract::WebSocketUpgrade,
) -> axum::response::Response {
    // 回显 subprotocol（浏览器握手契约，见 session_ws_upgrade 注释）。
    ws.protocols(["ava"])
        .on_upgrade(move |socket| handle_workflow_ws(socket, state, id))
}

/// 工作流 WS 事件推送循环：先发运行态快照（前端冷启动对齐），后转发增量事件。
async fn handle_workflow_ws(socket: axum::extract::ws::WebSocket, state: SharedState, id: String) {
    use futures_util::{SinkExt, StreamExt};

    let (mut sender, mut _receiver) = socket.split();
    let ws = active_ws(&state).await;
    let mut rx = match state.workflow.subscribe(&id) {
        Ok(rx) => rx,
        Err(e) => {
            let _ = sender
                .send(axum::extract::ws::Message::Text(
                    json!({ "kind": "error", "message": e }).to_string().into(),
                ))
                .await;
            return;
        }
    };
    // 连接建立即推送当前运行态全量（前端冷启动对齐）。
    if let Some(run) = state.workflow.get(&ws, &id) {
        let message = ava_server::workflow::WorkflowWsMessage::State { state: run };
        if let Ok(payload) = serde_json::to_string(&message) {
            let _ = sender
                .send(axum::extract::ws::Message::Text(payload.into()))
                .await;
        }
    }
    loop {
        match rx.recv().await {
            Ok(event) => {
                let message = ava_server::workflow::WorkflowWsMessage::Event { event };
                let payload = serde_json::to_string(&message).unwrap_or_else(|_| "{}".into());
                if sender
                    .send(axum::extract::ws::Message::Text(payload.into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}
