//! 座位级端点门禁（P5 座位显式化，方案 §3.5）。
//!
//! butler 端点读写的是**本进程常驻座位**的数据（宿主会话、注意力提醒、名册），
//! 只有与座位同 uid 的登录用户可访问。多租户留待独立立项，在此之前其他登录
//! 用户一律 `409`——fail-closed，避免读写到别的席位的数据。
//!
//! 未注入 [`Identity`]（未登录）由上游 `login_guard` 401，这里仅做座位归属判定。

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;

use super::identity::Identity;
use crate::seat::SeatSlot;

/// 座位归属门禁：请求身份必须与当前绑定座位同 uid（未绑定座位一律 409）。
pub async fn seat_guard(
    State(seat): State<Arc<SeatSlot>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    // 先取判定结果再消费请求（`extensions()` 借用不能跨 `next.run`）。
    let verdict = req
        .extensions()
        .get::<Identity>()
        .map(|identity| seat.is_seat(identity.partition()));
    match verdict {
        None => (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "会话令牌无效或未登录" })),
        )
            .into_response(),
        Some(false) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "当前进程已绑定其他登录席位，请重新登录" })),
        )
            .into_response(),
        Some(true) => next.run(req).await,
    }
}
