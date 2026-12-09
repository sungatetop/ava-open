//! 请求身份上下文（去进程级化 P2）。
//!
//! `login_guard` 校验通过后构造 [`Identity`] 注入请求 extensions；数据端点
//! 自 P3 起经提取器显式取得「当前请求归属的用户分区」，替代读进程级
//! `current_user` 全局绑定。公共端点（health / auth / 机器通道）不注入——
//! 它们不触用户分区数据。

use std::path::Path;
use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;

use ava_harness::transcript::UserPartition;

/// 请求身份：登录 uid + 构造期固定的用户分区。
///
/// 分区路径在构造期定格（`<data_dir>/users/<uid>/`），登录/切号不使已注入
/// 的身份漂移——单请求内读写全部落在同一分区。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    uid: Arc<str>,
    partition: Arc<UserPartition>,
}

impl Identity {
    /// 由登录 uid 构造（非法 uid fail-closed：uid 来自 `validate_token`，
    /// 登录侧保证合法，非法属编程错误，不得回退公共根）。
    pub fn new(data_dir: &Path, uid: &str) -> Result<Self, ava_harness::transcript::UserPathError> {
        let partition = Arc::new(UserPartition::for_user(data_dir, uid)?);
        Ok(Self {
            uid: Arc::from(uid),
            partition,
        })
    }

    /// 登录 uid。
    pub fn uid(&self) -> &str {
        &self.uid
    }

    /// 用户分区（路径构造期固定，登录/切号不漂移）。
    pub fn partition(&self) -> &Arc<UserPartition> {
        &self.partition
    }
}

/// 数据端点提取器：从请求 extensions 取 login_guard 注入的身份；
/// 缺失（路由绕过门禁或未登录通道误用）一律 401 fail-closed。
impl<S: Send + Sync> FromRequestParts<S> for Identity {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<Identity>().cloned().ok_or_else(|| {
            tracing::warn!("请求缺少 Identity（login_guard 未注入），按未登录拒绝");
            (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({ "error": "会话令牌无效或未登录" })),
            )
                .into_response()
        })
    }
}

#[cfg(test)]
#[path = "identity_tests.rs"]
mod tests;
