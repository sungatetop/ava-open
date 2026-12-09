//! 消息通知中心代理端点（P4，后端唯一权威为 ava_square）。
//!
//! ava-app 不直连 ava_square：`/v1/notifications*` 统一转发到当前影子账号
//! 所属的企业广场（`user.external_registry`），鉴权用密钥库中的 square JWT
//! （键 `square:user_token:<square_user_id>`，企业登录成功时写入；取法与
//! 企业改密代理 [`super::enterprise_auth::enterprise_password`] 一致）。
//! square 响应体原样透传（扁平 `{status, ...}` 契约），不重新包装。

use axum::extract::{Path, Query, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use ava_server::auth::User;

use crate::routes::auth::auth_err;
use crate::routes::enterprise_auth::SQUARE_TOKEN_KEY_PREFIX;
use crate::SharedState;
use ava_server::middleware::Identity;

/// square 用户端通知路径前缀（设计 §6.2）。
const SQUARE_NOTIFICATIONS_PREFIX: &str = "/square/v1/notifications";

/// 通知列表 query（`unread_only` / `since` / `page` / `limit`，分页语义由 square 裁决）。
#[derive(Debug, Deserialize)]
pub struct NotificationListQuery {
    unread_only: Option<bool>,
    since: Option<i64>,
    page: Option<i64>,
    limit: Option<i64>,
}

/// 企业上下文：广场地址 + square JWT（由本地会话解析）。
pub(crate) struct SquareContext {
    pub(crate) base: String,
    pub(crate) square_token: String,
}

/// 本地会话 → 企业上下文：仅企业影子用户可用（本地账号无 square JWT）。
pub(crate) fn square_context(
    state: &SharedState,
    identity: &Identity,
) -> Result<SquareContext, (StatusCode, String)> {
    let user: User = state.auth.user_by_id(identity.uid()).map_err(auth_err)?;
    resolve_square_context(state, &user)
}

/// 企业上下文（可选）：`Ok(None)` 表示个人账号。
///
/// 个人账号没有企业信箱，通知端点应以 200 空结果响应，而不是 400——否则前端
/// 每次登录 / WS 重连都会收到一条 400 错误并在控制台刷屏（UX 报告 P1-2）。
fn optional_square_context(
    state: &SharedState,
    identity: &Identity,
) -> Result<Option<SquareContext>, (StatusCode, String)> {
    let user: User = state.auth.user_by_id(identity.uid()).map_err(auth_err)?;
    if user.external_source.as_deref() != Some("square") {
        return Ok(None);
    }
    resolve_square_context(state, &user).map(Some)
}

/// 影子用户 → 广场地址 + square JWT（密钥库取法与企业改密代理一致）。
fn resolve_square_context(
    state: &SharedState,
    user: &User,
) -> Result<SquareContext, (StatusCode, String)> {
    if user.external_source.as_deref() != Some("square") {
        return Err((StatusCode::BAD_REQUEST, "当前账号不是企业账号".to_string()));
    }
    let base = user
        .external_registry
        .clone()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                "会话已失效，请重新登录".to_string(),
            )
        })?;
    let token_key = format!("{SQUARE_TOKEN_KEY_PREFIX}{}", user.id);
    let partition = ava_harness::transcript::UserPartition::for_user(&state.data_dir, &user.id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // 块作用域收口：std MutexGuard !Send，绝不能跨 await 持有。
    let square_token = {
        let store = state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store.get_in(&partition, &token_key).ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                "企业凭据缺失，请重新登录企业账号".to_string(),
            )
        })?
    };
    Ok(SquareContext { base, square_token })
}

/// 转发 square 用户端请求：Bearer square JWT，响应（状态码 + 响应体）原样透传。
/// `prefix` 为 square 侧路径前缀（通知 [`SQUARE_NOTIFICATIONS_PREFIX`] / 积分
/// [`super::square_credits::SQUARE_CREDITS_PATH`] 等），`path` 为前缀内的子路径。
pub(crate) async fn proxy_square(
    state: &SharedState,
    ctx: SquareContext,
    method: Method,
    prefix: &str,
    path: &str,
    query: &[(&str, String)],
) -> Result<Response, (StatusCode, String)> {
    let url = format!("{}{prefix}{path}", ctx.base.trim_end_matches('/'));
    let mut req = state
        .enterprise
        .http()
        .request(method, url)
        .bearer_auth(&ctx.square_token);
    if !query.is_empty() {
        req = req.query(query);
    }
    let resp = req.send().await.map_err(|e| {
        tracing::warn!(error = %e, "square notifications proxy unreachable");
        (StatusCode::BAD_GATEWAY, "无法连接企业广场".to_string())
    })?;
    let status = resp.status();
    let body = resp.bytes().await.map_err(|e| {
        tracing::warn!(error = %e, "square notifications proxy body read failed");
        (StatusCode::BAD_GATEWAY, "无法连接企业广场".to_string())
    })?;
    Ok((status, body).into_response())
}

// ---- GET /v1/notifications ----

/// 我的通知列表（query 原样透传 square；`since` 游标补齐离线期间的通知）。
pub async fn notification_list(
    State(state): State<SharedState>,
    identity: Identity,
    Query(query): Query<NotificationListQuery>,
) -> Result<Response, (StatusCode, String)> {
    let Some(ctx) = optional_square_context(&state, &identity)? else {
        return Ok(Json(serde_json::json!({
            "status": "ok",
            "notifications": [],
            "total": 0,
            "unread": 0,
            "next_since": null
        }))
        .into_response());
    };
    let mut pairs: Vec<(&str, String)> = Vec::new();
    if let Some(v) = query.unread_only {
        pairs.push(("unread_only", v.to_string()));
    }
    if let Some(v) = query.since {
        pairs.push(("since", v.to_string()));
    }
    if let Some(v) = query.page {
        pairs.push(("page", v.to_string()));
    }
    if let Some(v) = query.limit {
        pairs.push(("limit", v.to_string()));
    }
    proxy_square(
        &state,
        ctx,
        Method::GET,
        SQUARE_NOTIFICATIONS_PREFIX,
        "",
        &pairs,
    )
    .await
}

// ---- GET /v1/notifications/unread-count ----

/// 未读数（启动 / 轮询点亮徽标）。
pub async fn notification_unread_count(
    State(state): State<SharedState>,
    identity: Identity,
) -> Result<Response, (StatusCode, String)> {
    let Some(ctx) = optional_square_context(&state, &identity)? else {
        return Ok(Json(serde_json::json!({ "status": "ok", "unread": 0 })).into_response());
    };
    proxy_square(
        &state,
        ctx,
        Method::GET,
        SQUARE_NOTIFICATIONS_PREFIX,
        "/unread-count",
        &[],
    )
    .await
}

// ---- POST /v1/notifications/read-all ----

/// 全部标记已读。
pub async fn notification_read_all(
    State(state): State<SharedState>,
    identity: Identity,
) -> Result<Response, (StatusCode, String)> {
    let Some(ctx) = optional_square_context(&state, &identity)? else {
        return Ok(Json(serde_json::json!({ "status": "ok", "updated": 0 })).into_response());
    };
    proxy_square(
        &state,
        ctx,
        Method::POST,
        SQUARE_NOTIFICATIONS_PREFIX,
        "/read-all",
        &[],
    )
    .await
}

// ---- POST /v1/notifications/{id}/read ----

/// 单条标记已读（幂等）。
pub async fn notification_read(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Response, (StatusCode, String)> {
    // square 侧 id 为 UUID；白名单校验防 URL 路径注入。
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err((StatusCode::BAD_REQUEST, "通知 id 不合法".to_string()));
    }
    let Some(ctx) = optional_square_context(&state, &identity)? else {
        return Ok(Json(serde_json::json!({ "status": "ok" })).into_response());
    };
    let path = format!("/{id}/read");
    proxy_square(
        &state,
        ctx,
        Method::POST,
        SQUARE_NOTIFICATIONS_PREFIX,
        &path,
        &[],
    )
    .await
}
