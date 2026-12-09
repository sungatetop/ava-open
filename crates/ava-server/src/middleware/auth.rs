//! HTTP 安全中间件：Origin 门禁。
//! 对浏览器请求执行 Origin 白名单校验；无 Origin 头（非浏览器）放行。

use axum::body::Body;
use axum::http::{HeaderValue, Request};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::security::origin_allowed;

/// Origin 门禁中间件：拦截非白名单浏览器来源。
///
/// 例外：`/v1/files/serve/*` 放行 `Origin: null`。该路由只读、按绝对路径镜像
/// 工作区文件，供 HTML 预览的沙箱 iframe（`sandbox="allow-scripts"` 无
/// `allow-same-origin`，源为不透明 `null`）加载同目录 js/css——ES module 与
/// `fetch` 属 CORS 请求会带 `Origin: null`，不放行则相对引用全部 403。
///
/// 放行不等于开放：`Origin: null` 可被任意外部网页经沙箱 iframe 伪造，serve
/// 路由因此要求 URL 携带本进程启动期随机生成的镜像 token（`/v1/files/serve/
/// {token}/{path}`，由 `GET /v1/files/serve-token` 发放——该端点不在本豁免
/// 范围，仅本机白名单来源可取）。无 token 一律 403。
pub async fn origin_guard(req: Request<Body>, next: Next) -> Response {
    let origin = req
        .headers()
        .get("origin")
        .and_then(|v: &HeaderValue| v.to_str().ok())
        .map(std::string::ToString::to_string);
    let opaque_serve =
        origin.as_deref() == Some("null") && req.uri().path().starts_with("/v1/files/serve/");
    if !opaque_serve && !origin_allowed(origin.as_deref()) {
        return (axum::http::StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    next.run(req).await
}

/// A2A Bearer Token 认证中间件。
///
/// 期望 token 来自环境变量 `AVA_A2A_TOKEN`。若未设置则视为开放（不校验），
/// 与当前默认行为一致。校验通过后，将解析出的用户身份（若有）注入请求扩展，
/// 供后续登录功能接入。
pub async fn a2a_auth(req: Request<Body>, next: Next) -> Response {
    let expected = std::env::var("AVA_A2A_TOKEN").ok();
    if let Some(expected) = expected {
        let provided = req
            .headers()
            .get("authorization")
            .and_then(|v: &HeaderValue| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(std::string::ToString::to_string);
        match provided {
            Some(p) if p == expected => {}
            _ => {
                return (
                    axum::http::StatusCode::UNAUTHORIZED,
                    "invalid or missing bearer token",
                )
                    .into_response();
            }
        }
    }
    next.run(req).await
}
