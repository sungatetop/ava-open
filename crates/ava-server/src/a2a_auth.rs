//! A2A 认证（阶段 2）：Bearer 共享令牌 + 调用方实例标识 principal。
//!
//! 基于 a2a-rs 官方 [`Authenticator`](ava_a2a::Authenticator) /
//! [`AuthContextExtractor`](ava_a2a::AuthContextExtractor) 端口实现：
//! - [`AvaInstanceAuthenticator`]：校验 `Authorization: Bearer` 令牌（令牌来源
//!   与 ava-cli 出站侧同名环境变量 `AVA_A2A_TOKEN` 对称，避免两套令牌）；
//! - [`AvaA2aExtractor`]：从 HTTP 头提取凭据与调用方自报实例标识
//!   （`X-Ava-Instance-Id`，缺省 `"external"`——本阶段只贯通管道，真实身份
//!   metadata.sender 在阶段 3 处理）；
//! - [`a2a_auth_middleware`]：axum 薄壳，提取 → 认证 → 把
//!   [`AuthPrincipal`](ava_a2a::AuthPrincipal) 放进 request extensions
//!   （a2a-rs transport 经 extensions 读取并写入 `RequestContext.principal`，
//!   最终在 `AvaAgentExecutor::execute` 可见）；失败返回 401 + JSON-RPC
//!   鉴权错误体（code -32001，对齐 a2a-rs JSON-RPC server error 风格）。
//!
//! 语义约定：仅在配置了 `AVA_A2A_TOKEN` 时挂载本中间件（fail-open）——未配置
//! 保持匿名放行，本地/单机与既有调用方行为零变化；卡片同步声明 securitySchemes。

use std::collections::HashMap;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::Value;

use ava_a2a::{
    A2AError, AuthContext, AuthContextExtractor, AuthPrincipal, Authenticator, SecurityScheme,
};

/// 调用方自报实例标识头（缺省 principal id 用 `"external"` 兜底）。
pub const INSTANCE_ID_HEADER: &str = "x-ava-instance-id";

/// A2A Bearer 共享令牌认证器（a2a-rs `Authenticator` 端口实现）。
#[derive(Clone)]
pub struct AvaInstanceAuthenticator {
    tokens: Vec<String>,
    scheme: SecurityScheme,
}

impl AvaInstanceAuthenticator {
    pub fn new(tokens: Vec<String>) -> Self {
        Self {
            tokens,
            scheme: SecurityScheme::http(
                "bearer".to_string(),
                None,
                Some("Ava instance A2A shared token (AVA_A2A_TOKEN)".to_string()),
            ),
        }
    }
}

#[async_trait]
impl Authenticator for AvaInstanceAuthenticator {
    async fn authenticate(&self, context: &AuthContext) -> Result<AuthPrincipal, A2AError> {
        self.validate_context(context)?;
        if !self.tokens.contains(&context.credential) {
            return Err(A2AError::Internal("invalid bearer token".to_string()));
        }
        // principal id：调用方自报实例标识，缺省 external（阶段 3 由
        // metadata.sender 替换为可信身份）。
        let id = context
            .get_metadata("instance_id")
            .cloned()
            .unwrap_or_else(|| "external".to_string());
        Ok(AuthPrincipal::new(id, "bearer".to_string()))
    }

    fn security_scheme(&self) -> &SecurityScheme {
        &self.scheme
    }

    fn validate_context(&self, context: &AuthContext) -> Result<(), A2AError> {
        if context.scheme_type != "bearer" {
            return Err(A2AError::Internal(format!(
                "invalid authentication scheme: expected 'bearer', got '{}'",
                context.scheme_type
            )));
        }
        Ok(())
    }
}

/// A2A 凭据提取器（a2a-rs `AuthContextExtractor` 端口实现）：读 Bearer 令牌
/// 与调用方实例标识头，打包为带 `instance_id` metadata 的认证上下文。
#[derive(Clone, Copy, Default)]
pub struct AvaA2aExtractor;

#[async_trait]
impl AuthContextExtractor for AvaA2aExtractor {
    async fn extract_from_headers(&self, headers: &HeaderMap) -> Option<AuthContext> {
        let auth = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())?;
        let mut parts = auth.splitn(2, ' ');
        let (kind, credential) = (parts.next()?, parts.next()?);
        if !kind.eq_ignore_ascii_case("bearer") {
            return None;
        }
        let mut context = AuthContext::new("bearer".to_string(), credential.to_string());
        if let Some(instance_id) = headers
            .get(INSTANCE_ID_HEADER)
            .and_then(|h| h.to_str().ok())
            .filter(|v| !v.is_empty())
        {
            context = context.with_metadata("instance_id".to_string(), instance_id.to_string());
        }
        Some(context)
    }

    async fn extract_from_query(&self, _params: &HashMap<String, String>) -> Option<AuthContext> {
        // Bearer 令牌不进查询串（凭据出现在 URL 即出现在访问日志与 referrer）。
        None
    }

    async fn extract_from_cookies(&self, _cookies: &str) -> Option<AuthContext> {
        None
    }
}

/// 认证中间件状态（`from_fn_with_state` 注入）。
#[derive(Clone)]
pub struct A2aAuthState {
    authenticator: AvaInstanceAuthenticator,
    extractor: AvaA2aExtractor,
}

/// A2A 端点认证中间件：成功则 principal 入 extensions 贯通 RequestContext，
/// 失败（凭据无效或缺失）返回 401 + JSON-RPC 鉴权错误体。
pub async fn a2a_auth_middleware(
    State(state): State<A2aAuthState>,
    req: Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let principal = match state.extractor.extract_from_headers(req.headers()).await {
        Some(context) => state.authenticator.authenticate(&context).await,
        None => Err(A2AError::Internal("missing bearer token".to_string())),
    };
    match principal {
        Ok(principal) => {
            let mut req = req;
            req.extensions_mut().insert(principal);
            next.run(req).await
        }
        Err(e) => unauthorized_response(&e),
    }
}

/// 401 + JSON-RPC 鉴权错误体（code -32001，对齐 a2a-rs JSON-RPC server error 风格）。
fn unauthorized_response(err: &A2AError) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": {
                "code": -32001,
                "message": format!("A2A authentication failed: {err}"),
            }
        })),
    )
        .into_response()
}

/// 给 A2A 路由（JSON-RPC / rest SSE / well-known 卡片）挂载 Bearer 认证。
///
/// 泛型保留调用方 router 的 state 类型（layer 不改变状态），使路由既可在
/// `with_state` 前后挂载；中间件自身经 `from_fn_with_state` 携带认证配置。
pub fn with_a2a_auth<S>(router: axum::Router<S>, token: &str) -> axum::Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let state = A2aAuthState {
        authenticator: AvaInstanceAuthenticator::new(vec![token.to_string()]),
        extractor: AvaA2aExtractor,
    };
    router.layer(axum::middleware::from_fn_with_state(
        state,
        a2a_auth_middleware,
    ))
}

#[cfg(test)]
#[path = "a2a_auth_tests.rs"]
mod tests;
