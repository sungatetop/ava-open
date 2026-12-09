//! 登录门禁（用户级数据隔离阶段四，决策 D4 fail-closed）：
//! 未登录（无有效会话）或请求会话令牌无效时，所有数据端点一律 `401`，
//! 仅放行账号生命周期端点。
//!
//! 豁免清单（未登录仍可用）：
//! - `/v1/health`：健康检查，不触用户数据；
//! - `/v1/auth/*`：注册 / 登录 / 登出 / 恢复登录态探测，登录前必须可用；
//! - `/v1/files/serve/*`：工作区文件镜像路由，鉴权由 URL 内置镜像 token
//!   承担（无 token 一律 403，见 `origin_guard` 注释）；沙箱 iframe 内的
//!   `<script>`/`<link>` 相对引用不带自定义请求头，无法过令牌校验；
//! - `/a2a`、`/.well-known/`、`/acp`：对外机器级通道，自带独立 Bearer 认证。
//!
//! 其余全部默认拒绝（含 `/v1/*` 数据端点与 `/ws/*` 事件流）：新增数据端点
//! 无需登记即受保护，符合 fail-closed 语义。
//!
//! 令牌校验（UX 报告缺陷⑨收紧）：请求令牌必须有效且属于已注册用户
//! （单机多席位模型，目录即边界）。校验通过后为请求构造并注入
//! [`Identity`]（去进程级化 P2）：uid + 构造期固定的用户分区，供数据端点
//! 提取显式分区上下文。P6 起分区完全由令牌对应 uid 决定，不再交叉校验
//! 进程级活跃用户（各席位按各自分区读写，互不可见）。

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;

use super::identity::Identity;
use crate::auth::AuthService;

/// 门禁状态（去进程级化 P2）：认证服务 + 数据根目录。校验通过后按请求令牌
/// 对应的登录 uid 构造 [`Identity`] 注入请求 extensions。
#[derive(Clone)]
pub struct GuardState {
    /// 认证服务（令牌校验 + 活跃席位判定）。
    pub auth: Arc<AuthService>,
    /// 数据根目录（`data_dir()`），分区根 = `<data_dir>/users/<uid>/`。
    pub data_dir: PathBuf,
}

/// 未登录仍可访问的路径（精确匹配或前缀）。
fn is_public_path(path: &str) -> bool {
    path == "/v1/health"
        || path.starts_with("/v1/auth/")
        || path.starts_with("/v1/files/serve/")
        || path.starts_with("/a2a")
        || path.starts_with("/.well-known/")
        || path.starts_with("/acp")
}

/// 从请求中提取会话令牌，兼容三种载体：
/// - `X-Ava-Token` 头（前端 HTTP 客户端统一附加）；
/// - `Authorization: Bearer <token>`（脚本 / e2e 调用习惯）；
/// - WS 子协议 `sec-websocket-protocol: ava, <token>`——浏览器 WebSocket
///   无法自定义请求头，前端经子协议携带令牌（见 ava-app-design.md 第 3 节）。
fn extract_request_token(headers: &HeaderMap) -> Option<String> {
    if let Some(t) = headers
        .get("x-ava-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        return Some(t.to_string());
    }
    if let Some(t) = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        return Some(t.to_string());
    }
    if let Some(t) = headers
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        // 子协议列表形如 `ava, <token>`：首段为通道标识，次段为令牌。
        .and_then(|v| v.split(',').map(str::trim).nth(1))
        .filter(|t| !t.is_empty())
    {
        return Some(t.to_string());
    }
    None
}

/// 会话令牌校验（缺陷⑨收紧）：令牌必须存在、有效（未过期）。`Ok` 携带登录
/// uid（供门禁构造 [`Identity`]），`Err` 携带拒绝原因，由调用方统一 401 并
/// 记录日志（日志只记原因与路径，不落令牌明文）。
fn verify_request_token(auth: &AuthService, headers: &HeaderMap) -> Result<String, &'static str> {
    let token = extract_request_token(headers).ok_or("缺少会话令牌")?;
    auth.validate_token(&token).map_err(|_| "令牌无效或已过期")
}

/// 未认证响应（UX D10 统一 JSON 契约，与数据端点错误形态一致，
/// 客户端经 parseErrorBody 提取 error 字段）。
fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({ "error": "会话令牌无效或未登录" })),
    )
        .into_response()
}

/// 登录门禁中间件：未登录或令牌无效时拒绝全部数据端点（fail-closed，D4 + 缺陷⑨）；
/// 校验通过则注入 [`Identity`]（显式分区身份）后放行。
pub async fn login_guard(
    State(guard): State<GuardState>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    if !is_public_path(&path) {
        match verify_request_token(&guard.auth, req.headers()) {
            Err(reason) => {
                tracing::warn!(path, reason, "login_guard 拒绝无效会话令牌");
                return unauthorized();
            }
            Ok(user_id) => match Identity::new(&guard.data_dir, &user_id) {
                Ok(identity) => {
                    req.extensions_mut().insert(identity);
                }
                Err(e) => {
                    // uid 来自 validate_token（登录侧保证合法），非法属编程错误：
                    // fail-closed 拒绝，不回退公共根。
                    tracing::warn!(path, error = %e, "login_guard 构造用户分区失败");
                    return unauthorized();
                }
            },
        }
    }
    next.run(req).await
}

#[cfg(test)]
#[path = "login_guard_tests.rs"]
mod tests;
