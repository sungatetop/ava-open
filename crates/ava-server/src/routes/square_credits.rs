//! 广场积分余额代理端点（个人中心展示）。
//!
//! ava-app 不直连 ava_square：`GET /v1/square/credits` 经本地会话解析企业
//! 上下文（复用 [`super::notifications::square_context`]），Bearer square JWT
//! 转发 square `GET /square/v1/gateway/my/credits`，响应（状态码 + 响应体）
//! 原样透传（扁平 `{status, data}` 契约），不重新包装。

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;

use crate::routes::notifications::{proxy_square, square_context};
use crate::SharedState;
use ava_server::middleware::Identity;

/// square 侧积分余额路径（用户端，非 admin）。
pub(crate) const SQUARE_CREDITS_PATH: &str = "/square/v1/gateway/my/credits";

/// square 侧个人用量路径（用户端，非 admin；days 天窗口聚合）。
pub(crate) const SQUARE_USAGE_PATH: &str = "/square/v1/gateway/my/usage";

/// square 侧个人逐条用量明细路径（用户端，非 admin；分页 + days 天窗口）。
pub(crate) const SQUARE_USAGE_LOGS_PATH: &str = "/square/v1/gateway/my/usage/logs";

// ---- GET /v1/square/credits ----

/// 当前企业账号的广场积分余额（余额 / 本月发放 / 本月消耗；月度惰性开户由 square 裁决）。
pub async fn my_credits(
    State(state): State<SharedState>,
    identity: Identity,
) -> Result<Response, (StatusCode, String)> {
    let ctx = square_context(&state, &identity)?;
    proxy_square(&state, ctx, Method::GET, SQUARE_CREDITS_PATH, "", &[]).await
}

// ---- GET /v1/square/usage?days=N ----

/// 当前企业账号的广场用量统计（days 天窗口：按模型分布 + 按日趋势，积分口径，
/// 响应体原样透传）。days 缺省 30，钳制到 [1, 365]。
pub async fn my_usage(
    State(state): State<SharedState>,
    identity: Identity,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, (StatusCode, String)> {
    let ctx = square_context(&state, &identity)?;
    let days = params
        .get("days")
        .and_then(|d| d.parse::<i64>().ok())
        .unwrap_or(30)
        .clamp(1, 365)
        .to_string();
    proxy_square(
        &state,
        ctx,
        Method::GET,
        SQUARE_USAGE_PATH,
        "",
        &[("days", days)],
    )
    .await
}

// ---- GET /v1/square/usage/logs?days=N&page=N&page_size=N ----

/// 当前企业账号的逐条用量明细（一次 LLM 调用一行：时间/消息摘要/模型/积分；
/// 分页时间倒序，响应体原样透传）。days=0 表示仅今天，缺省 30。
pub async fn my_usage_logs(
    State(state): State<SharedState>,
    identity: Identity,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, (StatusCode, String)> {
    let ctx = square_context(&state, &identity)?;
    let days = params
        .get("days")
        .and_then(|d| d.parse::<i64>().ok())
        .unwrap_or(30)
        .clamp(0, 365)
        .to_string();
    let page = params
        .get("page")
        .and_then(|d| d.parse::<i64>().ok())
        .unwrap_or(1)
        .max(1)
        .to_string();
    let page_size = params
        .get("page_size")
        .and_then(|d| d.parse::<i64>().ok())
        .unwrap_or(20)
        .clamp(1, 100)
        .to_string();
    proxy_square(
        &state,
        ctx,
        Method::GET,
        SQUARE_USAGE_LOGS_PATH,
        "",
        &[("days", days), ("page", page), ("page_size", page_size)],
    )
    .await
}
