//! 本轮改动文件（deliverables 一期）读取端点：摘要 + 逐文件 diff 按需拉取。
//! 数据源为 [`ava_server::session_run::ChangesStore`]，读取前经
//! SessionService 懒加载回灌 sidecar 持久化历史（Phase 4）——仅 server
//! 重启后记录被容量淘汰 / 会话删除时 404，前端据此隐藏卡片。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};

use crate::SharedState;
use ava_server::middleware::Identity;
use ava_server::session_run::WorkspaceChangesSummary;

/// 一轮改动摘要（前端轮尾卡片数据；`files` 与逐文件 diff 按下标对齐）。
async fn session_changes_summary(
    State(state): State<SharedState>,
    identity: Identity,
    Path((session_id, seq)): Path<(String, u64)>,
) -> Result<Json<impl serde::Serialize>, (StatusCode, String)> {
    let summary = state
        .sessions
        .changes_summary(identity.partition(), &session_id, seq)
        .ok_or((StatusCode::NOT_FOUND, "changes record not found".to_string()))?;
    Ok(Json(summary))
}

/// 一轮中第 `index` 个文件的前后对比（与摘要 `files[index]` 对齐）。
async fn session_changes_file_diff(
    State(state): State<SharedState>,
    identity: Identity,
    Path((session_id, seq, index)): Path<(String, u64, usize)>,
) -> Result<Json<impl serde::Serialize>, (StatusCode, String)> {
    let diff = state
        .sessions
        .changes_file_diff(identity.partition(), &session_id, seq, index)
        .ok_or((
            StatusCode::NOT_FOUND,
            "changes record or file not found".to_string(),
        ))?;
    Ok(Json(diff))
}

/// 会话全部轮次改动摘要列表（队首最旧；`workspace_changes` 事件仅广播不落
/// transcript，前端重启后凭此回灌历史轮次卡片坐标）。空列表返回 200。
async fn session_changes_list(
    State(state): State<SharedState>,
    identity: Identity,
    Path(session_id): Path<String>,
) -> Json<Vec<WorkspaceChangesSummary>> {
    Json(state.sessions.changes_summaries(identity.partition(), &session_id))
}

/// 本轮改动文件端点路由。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/v1/sessions/{id}/changes", get(session_changes_list))
        .route(
            "/v1/sessions/{id}/changes/{seq}",
            get(session_changes_summary),
        )
        .route(
            "/v1/sessions/{id}/changes/{seq}/files/{index}/diff",
            get(session_changes_file_diff),
        )
}
