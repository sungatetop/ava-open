//! 飞书账号生命周期：扫码注册会话状态机 + REST 端点（注册/取消/状态/移除账号）。
//!
//! 状态机：`Idle → QrReady → Connected | Denied | Expired`。
//! 后台 tokio 任务按 `interval`（`slow_down` 时 +5s）轮询注册原语（见
//! `ava_channel::adapter::feishu_registration`），成功后落盘凭证
//! （app_id → channels.json 非敏感字段，app_secret → secrets.json），
//! 重建适配器并自动建立长连接。重复 `start` 会取消旧会话并重新发起；
//! `start` 携带已有 app_id 时为「重新授权」（对已有应用重走扫码确认）。
//!
//! 注意：device-grant poll 无「已扫码」细分信号（authorization_pending 只
//! 表示未完成），故不做 QrReady 期间的中途相位迁移，前端步骤条不依赖该信号。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_channel::adapter::feishu_registration::{self, Domain, RegisterPoll};
use ava_channel::model::ChannelKind;
use ava_harness::transcript::UserPartition;
use ava_server::channels::ChannelService;
use ava_server::secrets::SecretStore;

use crate::SharedState;

/// 飞书 app_secret 在密钥库中的键（与手动配置路径共用）。
const FEISHU_APP_SECRET_KEY: &str = "channel:feishu:app_secret";
/// 轮询退避增量（RFC 8628 `slow_down` 语义：interval +5s）。
const SLOW_DOWN_INCREMENT: Duration = Duration::from_secs(5);
/// 会话最长存活兜底（begin 返回 ~600s，留 60s 缓冲覆盖网络抖动）。
const SESSION_MAX_AGE: Duration = Duration::from_secs(660);

/// 注册会话阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    /// 无进行中的注册会话（或已被取消）。
    #[default]
    Idle,
    /// 二维码已生成，等待用户扫码/确认（device-grant poll 无「已扫码」细分
    /// 信号，QrReady 期间不做中途相位迁移）。
    QrReady,
    /// 授权成功且凭证已落盘、渠道已启动。
    Connected,
    /// 用户在手机上拒绝授权。
    Denied,
    /// 链接过期 / 会话超时。
    Expired,
}

impl Phase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::QrReady => "qr_ready",
            Self::Connected => "connected",
            Self::Denied => "denied",
            Self::Expired => "expired",
        }
    }
}

/// 会话可变状态（`std::sync::Mutex` 短临界区，不跨 `.await` 持锁）。
#[derive(Debug, Clone, Default)]
struct SessionState {
    phase: Phase,
    qr_url: String,
    user_code: String,
    expires_at: Option<Instant>,
    app_id: Option<String>,
    error: Option<String>,
}

/// 飞书扫码注册会话（单实例；重复 start 取消旧会话并重启）。
pub struct FeishuRegisterSession {
    http: reqwest::Client,
    channels: Arc<ChannelService>,
    secrets: Arc<Mutex<SecretStore>>,
    state: Arc<Mutex<SessionState>>,
    /// 轮询取消信号：start 换新，cancel / 新 start 通知旧任务退出。
    cancel_tx: Arc<Mutex<Option<tokio::sync::watch::Sender<bool>>>>,
}

impl FeishuRegisterSession {
    pub fn new(channels: Arc<ChannelService>, secrets: Arc<Mutex<SecretStore>>) -> Self {
        Self {
            http: reqwest::Client::new(),
            channels,
            secrets,
            state: Arc::new(Mutex::new(SessionState::default())),
            cancel_tx: Arc::new(Mutex::new(None)),
        }
    }

    /// 发起注册：init 环境校验 → begin 取二维码 → 落状态 → 后台轮询任务。
    ///
    /// `reauth_app_id` 为已有应用的 app_id：传入时对已有应用重走扫码确认（重新授权）。
    /// `partition` 为发起请求时的座位分区；后台任务在成功后把凭据写入同一分区。
    pub async fn start(
        &self,
        reauth_app_id: Option<String>,
        partition: UserPartition,
    ) -> Result<(), String> {
        self.cancel_inner();
        let domain = Domain::Feishu;
        // init/begin 失败：落 Idle + error，错误同步返回给调用方（前端 toast）。
        let begin = match async {
            feishu_registration::init(&self.http, domain).await?;
            feishu_registration::begin(&self.http, domain, reauth_app_id.as_deref()).await
        }
        .await
        {
            Ok(begin) => begin,
            Err(e) => {
                let msg = e.to_string();
                tracing::warn!(%msg, "feishu register: init/begin failed");
                let mut st = self.lock_state();
                st.phase = Phase::Idle;
                st.error = Some(msg.clone());
                return Err(msg);
            }
        };
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        *self.lock_cancel() = Some(cancel_tx);
        {
            let mut st = self.lock_state();
            st.phase = Phase::QrReady;
            st.qr_url = begin.qr_url.clone();
            st.user_code = begin.user_code.clone();
            st.app_id = None;
            st.error = None;
            st.expires_at = Some(Instant::now() + begin.expire_in.min(SESSION_MAX_AGE));
        }
        let device_code = begin.device_code;
        let interval = begin.interval;
        let deadline = Instant::now() + begin.expire_in.min(SESSION_MAX_AGE);
        tokio::spawn(poll_loop(
            self.http.clone(),
            domain,
            device_code,
            interval,
            deadline,
            cancel_rx,
            Arc::clone(&self.channels),
            Arc::clone(&self.secrets),
            Arc::clone(&self.state),
            partition,
        ));
        tracing::info!("feishu register: session started, waiting for scan");
        Ok(())
    }

    /// 取消进行中的注册会话（停止后台轮询并回到 Idle）。
    pub fn cancel(&self) {
        self.cancel_inner();
    }

    /// 通知旧轮询任务退出并清空会话状态。
    fn cancel_inner(&self) {
        if let Some(tx) = self.lock_cancel().take() {
            let _ = tx.send(true);
        }
        let mut st = self.lock_state();
        *st = SessionState::default();
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, SessionState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_cancel(&self) -> std::sync::MutexGuard<'_, Option<tokio::sync::watch::Sender<bool>>> {
        self.cancel_tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// 轮询循环：按 interval 调用单次 poll 原语直至终态 / 超时 / 取消。
#[allow(clippy::too_many_arguments)]
async fn poll_loop(
    http: reqwest::Client,
    domain: Domain,
    device_code: String,
    mut interval: Duration,
    deadline: Instant,
    mut cancel_rx: tokio::sync::watch::Receiver<bool>,
    channels: Arc<ChannelService>,
    secrets: Arc<Mutex<SecretStore>>,
    state: Arc<Mutex<SessionState>>,
    partition: UserPartition,
) {
    let set_phase = |state: &Mutex<SessionState>,
                     phase: Phase,
                     error: Option<String>,
                     app_id: Option<String>| {
        let mut st = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st.phase = phase;
        st.error = error;
        st.app_id = app_id;
    };
    loop {
        if Instant::now() >= deadline {
            set_phase(&state, Phase::Expired, None, None);
            tracing::info!("feishu register: session timed out");
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep(interval) => {}
            _ = cancel_rx.changed() => return,
        }
        if *cancel_rx.borrow() {
            return;
        }
        match feishu_registration::poll(&http, domain, &device_code).await {
            Ok(RegisterPoll::Pending) => {
                // 协议无「已扫码」细分信号，保持 QrReady 直至终态。
            }
            Ok(RegisterPoll::SlowDown) => {
                interval += SLOW_DOWN_INCREMENT;
            }
            Ok(RegisterPoll::Denied) => {
                set_phase(&state, Phase::Denied, None, None);
                tracing::info!("feishu register: user denied authorization");
                return;
            }
            Ok(RegisterPoll::Expired) => {
                set_phase(&state, Phase::Expired, None, None);
                tracing::info!("feishu register: qr link expired");
                return;
            }
            Ok(RegisterPoll::Success {
                app_id,
                app_secret,
                open_id,
                ..
            }) => {
                match persist_and_start(
                    &channels,
                    &secrets,
                    &partition,
                    &app_id,
                    &app_secret,
                    open_id.as_deref(),
                )
                .await
                {
                    Ok(()) => {
                        set_phase(&state, Phase::Connected, None, Some(app_id.clone()));
                        tracing::info!(%app_id, "feishu register: connected, credentials persisted");
                    }
                    Err(msg) => {
                        set_phase(&state, Phase::Expired, Some(msg.clone()), None);
                        tracing::warn!(%msg, "feishu register: persist credentials failed");
                    }
                }
                return;
            }
            // 瞬态网络错误：按 interval 继续轮询直至超时兜底。
            Err(e) => {
                tracing::debug!(%e, "feishu register: poll transient error, retrying");
            }
        }
    }
}

/// 成功后落盘凭证并自动建立长连接：
/// app_secret → secrets.json（0600），app_id → channels.json 并启用，随后
/// 重建适配器 + start（幂等）。白名单为空且拿到应用主人 `open_id` 时，
/// 将主人填入白名单（对齐 openclaw `getAppOwnerOpenId` 语义），扫码者即刻可用。
async fn persist_and_start(
    channels: &ChannelService,
    secrets: &Mutex<SecretStore>,
    partition: &UserPartition,
    app_id: &str,
    app_secret: &str,
    open_id: Option<&str>,
) -> Result<(), String> {
    {
        let mut store = secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store
            .set_in(partition, FEISHU_APP_SECRET_KEY, app_secret)
            .map_err(|e| format!("写入密钥库失败: {e}"))?;
    }
    let mut config = channels.config();
    config.feishu = Some(ava_channel::adapter::FeishuConfig {
        app_id: app_id.to_string(),
        // 敏感字段只存密钥库，config 中恒为空。
        app_secret: None,
        is_enabled: true,
        ..Default::default()
    });
    if config.allowlist.is_empty() {
        if let Some(open_id) = open_id.map(str::trim).filter(|s| !s.is_empty()) {
            config.allowlist = vec![open_id.to_string()];
            tracing::info!(%open_id, "feishu register: allowlist initialized with owner open_id");
        }
    }
    let snapshot = ava_server::channels::ChannelSecrets::resolve(
        partition,
        &secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    channels.set_config(config, &snapshot).await;
    channels
        .start(ChannelKind::new(ChannelKind::FEISHU))
        .await
        .map_err(|e| format!("启动飞书渠道失败: {e}"))?;
    Ok(())
}

/// POST /v1/channels/feishu/register/start：发起扫码注册，返回二维码信息。
///
/// 请求体可选 `{"reauth": true}`：对已有应用重走扫码确认（重新授权）；
/// 无 body 或 `reauth=false` 时为新建应用注册。
pub async fn register_start(
    State(state): State<SharedState>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let reauth = body
        .as_ref()
        .and_then(|Json(v)| v.get("reauth"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let reauth_app_id = if reauth {
        let app_id = state
            .channels
            .config()
            .feishu
            .map(|c| c.app_id)
            .filter(|s| !s.is_empty())
            .ok_or((
                StatusCode::BAD_REQUEST,
                "尚未配置飞书账号，无需重新授权".to_string(),
            ))?;
        Some(app_id)
    } else {
        None
    };
    let reg = &state.feishu_register;
    let partition = state.seat.partition_or_public(&state.data_dir);
    reg.start(reauth_app_id, partition)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    let st = reg
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let expires_in = st
        .expires_at
        .map(|t| t.saturating_duration_since(Instant::now()).as_secs())
        .unwrap_or(0);
    Ok(Json(json!({
        "qr_url": st.qr_url,
        "user_code": st.user_code,
        "expires_in": expires_in,
    })))
}

/// POST /v1/channels/feishu/register/cancel：取消注册会话。
pub async fn register_cancel(State(state): State<SharedState>) -> Json<Value> {
    state.feishu_register.cancel();
    Json(json!({ "ok": true }))
}

/// GET /v1/channels/feishu/register/status：查询注册会话状态。
pub async fn register_status(State(state): State<SharedState>) -> Json<Value> {
    let st = state
        .feishu_register
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let expires_in = st
        .expires_at
        .map(|t| t.saturating_duration_since(Instant::now()).as_secs())
        .unwrap_or(0);
    Json(json!({
        "status": st.phase.as_str(),
        "qr_url": st.qr_url,
        "user_code": st.user_code,
        "app_id": st.app_id,
        "error": st.error,
        "expires_in": expires_in,
    }))
}

/// POST /v1/channels/feishu/remove：移除账号（停连接 + 删密钥 + 清配置并重建适配器）。
///
/// 与「暂停」（复用 `POST /v1/channels/feishu/stop`，保留配置）相对：本端点彻底解绑，
/// 清空 channels.json 的 feishu 配置与 secrets 中的 app_secret，需重新扫码接入。
pub async fn remove(State(state): State<SharedState>) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = state.seat.partition_or_public(&state.data_dir);
    // 1) 停止长连接（未启动时报错可忽略）。
    if let Err(e) = state
        .channels
        .stop(ChannelKind::new(ChannelKind::FEISHU))
        .await
    {
        tracing::debug!(%e, "feishu remove: stop non-running adapter (ignored)");
    }
    // 2) 删除密钥（不跨 await 持锁）。
    state
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove_in(&partition, FEISHU_APP_SECRET_KEY)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // 3) 清空 feishu 配置 → 落盘 + 重建适配器（set_config 内部完成）。
    let mut config = state.channels.config();
    config.feishu = None;
    let snapshot = ava_server::channels::ChannelSecrets::resolve(
        &partition,
        &state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    state.channels.set_config(config, &snapshot).await;
    tracing::info!("feishu remove: account removed, credentials cleared");
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
#[path = "channels_feishu_register_tests.rs"]
mod tests;
