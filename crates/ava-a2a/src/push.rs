//! push webhook 投递（阶段 6 P2 安全层）：JWT 签发 + [`AsyncPushNotifier`] 实现。
//!
//! P2 落地的 push notification 使用 SDK `HttpPushNotificationSender`（Bearer
//! 取 `config.token`）；本模块在其语义之上补官方 JWT/JWKS 安全层——SDK sender
//! 的请求头为私有构造不可覆写，故按官方 webhook 语义自实现投递（镜像 SDK 的
//! 重试/退避/4xx 不重试语义；URL HTTPS/localhost 校验仍由 config 写入侧的
//! `set_validated` 承担，投递面信任已校验的配置）。
//!
//! JWT：3 段式 EdDSA（复用卡签名 [`CardSigner`] 同一 Ed25519 密钥对），claims
//! `iss`(实例 id) / `aud`(config.url) / `iat` / `exp`(5min) / `taskId`；验签方
//! 经实例 `/.well-known/jwks.json` 取公钥（header 不内嵌 jwk）。
//! fail-open：签发失败（密钥设施不可用）降级回 `config.token` Bearer，不阻断
//! webhook 本体——与卡签名/鉴权的 fail-open 同风格。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use a2a_rs::domain::{ListTaskPushNotificationConfigsParams, TaskPushNotificationConfig};
use a2a_rs::{
    A2AError, AsyncNotificationManager, AsyncPushNotifier, InMemoryTaskStorage,
    TaskArtifactUpdateEvent, TaskStatusUpdateEvent,
};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};

use crate::signing::CardSigner;

/// JWT 有效期（秒）：5 分钟（单次投递窗口远小于此，验签方按本地时钟宽容判定）。
const JWT_TTL_SECS: i64 = 300;

/// webhook 投递参数（镜像 SDK `HttpPushNotificationSender` 默认值）。
const TIMEOUT_SECS: u64 = 30;
const MAX_RETRIES: u32 = 3;
const BACKOFF_MS: u64 = 1000;

/// 终态/Artifact 事件 webhook 投递器：config 经 [`AsyncNotificationManager`]
/// 读取（与 JSON-RPC/REST 配置 CRUD 同一 store），请求附 JWT Bearer。
pub struct JwtPushNotifier {
    storage: InMemoryTaskStorage,
    signer: Option<CardSigner>,
    issuer: String,
    client: reqwest::Client,
}

impl JwtPushNotifier {
    /// 构造：`storage` 为配置 store；`signer` 为实例卡签名密钥（None = fail-open
    /// 降级 `config.token`）；`issuer` 为实例 id（JWT `iss` claim）。
    pub fn new(
        storage: InMemoryTaskStorage,
        signer: Option<CardSigner>,
        issuer: impl Into<String>,
    ) -> Self {
        Self {
            storage,
            signer,
            issuer: issuer.into(),
            client: reqwest::Client::new(),
        }
    }

    /// Authorization 头：优先 JWT（签名失败/无 signer 时 fail-open 回退
    /// `config.token`；两者皆无则 None——不带头直接投递）。
    fn authorization(&self, config: &TaskPushNotificationConfig, task_id: &str) -> Option<String> {
        if let Some(signer) = self.signer.as_ref() {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or_default();
            let claims = serde_json::json!({
                "iss": self.issuer,
                "aud": config.url,
                "iat": now,
                "exp": now + JWT_TTL_SECS,
                "taskId": task_id,
            });
            if let Ok(jwt) = signer.sign_jwt(&claims) {
                return Some(format!("Bearer {jwt}"));
            }
        }
        (!config.token.is_empty()).then(|| format!("Bearer {}", config.token))
    }

    /// 投递 JSON 体到 config.url（镜像 SDK 重试语义：指数退避，4xx 不重试）。
    async fn post_with_retry(&self, config: &TaskPushNotificationConfig, body: &serde_json::Value) {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if let Some(auth) = self.authorization(config, &config.task_id) {
            if let Ok(value) = HeaderValue::from_str(&auth) {
                headers.insert(AUTHORIZATION, value);
            }
        }

        let mut last_error = None;
        for attempt in 0..=MAX_RETRIES {
            if attempt > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(
                    BACKOFF_MS * (1 << (attempt - 1)),
                ))
                .await;
            }
            match self
                .client
                .post(&config.url)
                .headers(headers.clone())
                .json(body)
                .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
                .send()
                .await
            {
                Ok(response) => {
                    let status = response.status();
                    if status.is_success() {
                        return;
                    }
                    last_error = Some(A2AError::Internal(format!(
                        "push webhook failed with status {status}"
                    )));
                    if status.is_client_error() {
                        break;
                    }
                }
                Err(e) => last_error = Some(A2AError::Internal(format!("push webhook: {e}"))),
            }
        }
        if let Some(error) = last_error {
            tracing::warn!(
                task_id = %config.task_id,
                error = %error,
                "webhook 投递失败（best-effort，已重试）"
            );
        }
    }

    /// 读取任务登记的全部 push config 并逐个投递（无登记配置为 no-op）。
    async fn deliver(&self, task_id: &str, event: &serde_json::Value) -> Result<(), A2AError> {
        let params = ListTaskPushNotificationConfigsParams {
            id: task_id.to_string(),
            metadata: None,
        };
        for config in self.storage.list_configs(&params).await? {
            self.post_with_retry(&config, event).await;
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl AsyncPushNotifier for JwtPushNotifier {
    async fn notify_status(
        &self,
        task_id: &str,
        event: &TaskStatusUpdateEvent,
    ) -> Result<(), A2AError> {
        match serde_json::to_value(event) {
            Ok(body) => self.deliver(task_id, &body).await,
            Err(e) => Err(A2AError::Internal(format!("event serialize: {e}"))),
        }
    }

    async fn notify_artifact(
        &self,
        task_id: &str,
        event: &TaskArtifactUpdateEvent,
    ) -> Result<(), A2AError> {
        match serde_json::to_value(event) {
            Ok(body) => self.deliver(task_id, &body).await,
            Err(e) => Err(A2AError::Internal(format!("event serialize: {e}"))),
        }
    }
}

/// 便于上层以 `Arc<dyn AsyncPushNotifier>` 装配（与 SDK registry 形态一致）。
impl From<JwtPushNotifier> for Arc<dyn AsyncPushNotifier> {
    fn from(notifier: JwtPushNotifier) -> Self {
        Arc::new(notifier)
    }
}
