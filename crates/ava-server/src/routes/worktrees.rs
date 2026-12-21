//! 宿主持信发布端点（ADR-001 D2）。
//!
//! 唯一对外暴露的发布入口：`POST /v1/worktrees/publish` 与收据查询
//! `GET /v1/worktrees/publish/receipts`。handler 只做路径边界校验与错误映射，
//! 实际编排（凭据解析 / git 子进程 / 收据落盘）在 [`ava_server::publish`]。

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use ava_server::middleware::Identity;
use ava_server::publish::{
    self, PublishError, PublishReceipt, PublishRequest, resolve_worktree_repo,
};
use ava_server::utils::workspace::resolve_allowed_absolute;

use crate::SharedState;

/// 结构化错误响应（`{"error": ..., "code": ...}`）。
type ApiError = (StatusCode, Json<Value>);

fn api_error(status: StatusCode, code: &str, message: impl Into<String>) -> ApiError {
    (
        status,
        Json(json!({ "error": message.into(), "code": code })),
    )
}

/// 将 [`PublishError`] 映射为 HTTP 错误（文本不含凭据）。
fn map_publish_error(err: &PublishError) -> ApiError {
    match err {
        PublishError::InvalidWorktreePath(_) => {
            api_error(StatusCode::BAD_REQUEST, "invalid_worktree_path", err.to_string())
        }
        PublishError::InvalidBranch(_) => {
            api_error(StatusCode::BAD_REQUEST, "invalid_branch", err.to_string())
        }
        PublishError::OriginHost(_) => {
            api_error(StatusCode::BAD_REQUEST, "origin_host", err.to_string())
        }
        PublishError::MissingCredential(_) => api_error(
            StatusCode::PRECONDITION_FAILED,
            "missing_git_credential",
            err.to_string(),
        ),
        PublishError::Executor(_) | PublishError::Io(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "publish_failed",
            err.to_string(),
        ),
    }
}

/// `worktree_path` 必须落在当前用户允许的工作区根之内（防越界访问）。
async fn check_workspace_boundary(
    state: &SharedState,
    identity: &Identity,
    worktree_path: &str,
) -> Result<(), ApiError> {
    let roots = super::files::allowed_roots(state, identity.partition()).await;
    resolve_allowed_absolute(&roots, worktree_path).map_err(|(status, message)| {
        api_error(
            status,
            "worktree_outside_workspace",
            format!("worktree_path not allowed: {message}"),
        )
    })?;
    Ok(())
}

/// POST /v1/worktrees/publish：受信发布一个 worktree 到 `origin` 的目标分支。
async fn publish_worktree(
    State(state): State<SharedState>,
    identity: Identity,
    Json(request): Json<PublishRequest>,
) -> Result<Json<PublishReceipt>, ApiError> {
    check_workspace_boundary(&state, &identity, &request.worktree_path).await?;
    // 凭据在同步闭包内短持锁读取（不跨 await 持锁），随后交由受信模块执行。
    let partition = identity.partition().clone();
    let (receipt, _path) = publish::publish_with_token_lookup(&request, move |key| {
        state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_in(&partition, key)
    })
    .await
    .map_err(|e| map_publish_error(&e))?;
    Ok(Json(receipt))
}

/// GET /v1/worktrees/publish/receipts?worktree_path=...：列出一个 worktree 所属仓库的发布收据。
async fn list_publish_receipts(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let worktree_path = q
        .get("worktree_path")
        .map(String::as_str)
        .unwrap_or("")
        .trim();
    check_workspace_boundary(&state, &identity, worktree_path).await?;
    let (repo_root, _) = resolve_worktree_repo(worktree_path).map_err(|e| map_publish_error(&e))?;
    let receipts = publish::list_receipts(&repo_root).map_err(|e| map_publish_error(&e))?;
    Ok(Json(json!({ "receipts": receipts })))
}

pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/v1/worktrees/publish", post(publish_worktree))
        .route("/v1/worktrees/publish/receipts", get(list_publish_receipts))
}
