//! 钉钉账号生命周期：扫码注册会话状态机 + REST 端点（注册/取消/状态/移除账号）。
//!
//! 状态机：`Idle → QrReady → Connected | Denied | Expired`（镜像
//! `channels_feishu_register`，差异见落地方案 §4）。后台 tokio 任务按 `interval`
//! 轮询注册原语（见 `ava_channel::adapter::dingtalk_registration`），成功后落盘凭证
//! （client_id → channels.json 非敏感字段，client_secret → secrets.json），
//! 重建适配器并自动建立 Stream 长连接。重复 `start` 会取消旧会话并重新发起。
//! 平台不支持增量授权，无 reauth 语义；注册响应无用户标识，不初始化白名单
//! （`binding.rs` 语义：空白名单 = 放行）。
//!
//! 注意：poll 协议无「已扫码」细分信号（WAITING 只表示未完成），故不做
//! QrReady 期间的中途相位迁移，前端步骤条也不依赖该信号。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_channel::adapter::dingtalk_registration::{self, RegisterPoll};
use ava_channel::model::ChannelKind;
use ava_harness::transcript::UserPartition;
use ava_server::channels::ChannelService;
use ava_server::secrets::SecretStore;

use crate::SharedState;

/// 钉钉 client_secret 在密钥库中的键（与手动配置路径共用）。
const DINGTALK_CLIENT_SECRET_KEY: &str = "channel:dingtalk:client_secret";
/// 会话最长存活兜底：begin 报 7200s 过长，收敛为 10 分钟（落地方案差异清单 #5，
/// 超时提示重新生成二维码——重新生成成本极低）。
const SESSION_MAX_AGE: Duration = Duration::from_secs(600);

/// 注册会话阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    /// 无进行中的注册会话（或已被取消）。
    #[default]
    Idle,
    /// 二维码已生成，等待用户扫码/确认（poll 协议无「已扫码」细分信号，
    /// QrReady 期间不做中途相位迁移）。
    QrReady,
    /// 授权成功且凭证已落盘、渠道已启动。
    Connected,
    /// 授权失败（用户拒绝 / 平台返回 FAIL）。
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
    expires_at: Option<Instant>,
    /// 授权成功的应用 Client ID（对外沿用飞书的 `app_id` 字段名，前端模板共用）。
    app_id: Option<String>,
    error: Option<String>,
}

/// 钉钉扫码注册会话（单实例；重复 start 取消旧会话并重启）。
pub struct DingTalkRegisterSession {
    http: reqwest::Client,
    channels: Arc<ChannelService>,
    secrets: Arc<Mutex<SecretStore>>,
    state: Arc<Mutex<SessionState>>,
    /// 轮询取消信号：start 换新，cancel / 新 start 通知旧任务退出。
    cancel_tx: Arc<Mutex<Option<tokio::sync::watch::Sender<bool>>>>,
}

impl DingTalkRegisterSession {
    pub fn new(channels: Arc<ChannelService>, secrets: Arc<Mutex<SecretStore>>) -> Self {
        Self {
            http: reqwest::Client::new(),
            channels,
            secrets,
            state: Arc::new(Mutex::new(SessionState::default())),
            cancel_tx: Arc::new(Mutex::new(None)),
        }
    }

    /// 发起注册：begin（内部 init→begin）取二维码 → 落状态 → 后台轮询任务。
    ///
    /// `partition` 为发起请求时的座位分区；后台任务在成功后把凭据写入同一分区。
    pub async fn start(&self, partition: UserPartition) -> Result<(), String> {
        self.cancel_inner();
        // init/begin 失败：落 Idle + error，错误同步返回给调用方（前端 toast）。
        let begin = match dingtalk_registration::begin(&self.http).await {
            Ok(begin) => begin,
            Err(e) => {
                let msg = e.to_string();
                tracing::warn!(%msg, "dingtalk register: init/begin failed");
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
            st.app_id = None;
            st.error = None;
            st.expires_at = Some(Instant::now() + begin.expire_in.min(SESSION_MAX_AGE));
        }
        let device_code = begin.device_code;
        let interval = begin.interval;
        let deadline = Instant::now() + begin.expire_in.min(SESSION_MAX_AGE);
        tokio::spawn(poll_loop(
            self.http.clone(),
            device_code,
            interval,
            deadline,
            cancel_rx,
            Arc::clone(&self.channels),
            Arc::clone(&self.secrets),
            Arc::clone(&self.state),
            partition,
        ));
        tracing::info!("dingtalk register: session started, waiting for scan");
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
/// 平台无 `slow_down` 语义，不设增量退避。
#[allow(clippy::too_many_arguments)]
async fn poll_loop(
    http: reqwest::Client,
    device_code: String,
    interval: Duration,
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
            tracing::info!("dingtalk register: session timed out");
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep(interval) => {}
            _ = cancel_rx.changed() => return,
        }
        if *cancel_rx.borrow() {
            return;
        }
        match dingtalk_registration::poll(&http, &device_code).await {
            Ok(RegisterPoll::Waiting) => {
                // 协议无「已扫码」细分信号，保持 QrReady 直至终态。
            }
            Ok(RegisterPoll::Fail(reason)) => {
                set_phase(&state, Phase::Denied, Some(reason.clone()), None);
                tracing::info!(%reason, "dingtalk register: authorization failed");
                return;
            }
            Ok(RegisterPoll::Expired) => {
                set_phase(&state, Phase::Expired, None, None);
                tracing::info!("dingtalk register: qr link expired");
                return;
            }
            Ok(RegisterPoll::Success {
                client_id,
                client_secret,
            }) => {
                match persist_and_start(&channels, &secrets, &partition, &client_id, &client_secret)
                    .await
                {
                    Ok(()) => {
                        set_phase(&state, Phase::Connected, None, Some(client_id.clone()));
                        tracing::info!(%client_id, "dingtalk register: connected, credentials persisted");
                    }
                    Err(msg) => {
                        set_phase(&state, Phase::Expired, Some(msg.clone()), None);
                        tracing::warn!(%msg, "dingtalk register: persist credentials failed");
                    }
                }
                return;
            }
            // 瞬态网络错误：按 interval 继续轮询直至超时兜底。
            Err(e) => {
                tracing::debug!(%e, "dingtalk register: poll transient error, retrying");
            }
        }
    }
}

/// 成功后落盘凭证并自动建立 Stream 长连接：
/// client_secret → secrets.json（0600），client_id → channels.json 并启用，随后
/// 重建适配器 + start（幂等）。钉钉注册响应无用户标识，无法复制飞书 owner
/// allowlist 初始化；保持 allowlist 为空（空白名单 = 放行，落地方案差异清单 #7）。
async fn persist_and_start(
    channels: &ChannelService,
    secrets: &Mutex<SecretStore>,
    partition: &UserPartition,
    client_id: &str,
    client_secret: &str,
) -> Result<(), String> {
    {
        let mut store = secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store
            .set_in(partition, DINGTALK_CLIENT_SECRET_KEY, client_secret)
            .map_err(|e| format!("写入密钥库失败: {e}"))?;
    }
    let mut config = channels.config();
    config.dingtalk = Some(ava_channel::adapter::DingTalkConfig {
        client_id: client_id.to_string(),
        // 敏感字段只存密钥库，config 中恒为空。
        client_secret: None,
        is_enabled: true,
        // 回复载体与其余开关取默认（AI 卡片 + 官方模板，dsh 开箱同款），
        // 可后续在配置中覆盖（自建模板 / markdown / 纯文本）。
        ..ava_channel::adapter::DingTalkConfig::default()
    });
    let snapshot = ava_server::channels::ChannelSecrets::resolve(
        partition,
        &secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    channels.set_config(config, &snapshot).await;
    channels
        .start(ChannelKind::new(ChannelKind::DINGTALK))
        .await
        .map_err(|e| format!("启动钉钉渠道失败: {e}"))?;
    Ok(())
}

/// POST /v1/channels/dingtalk/register/start：发起扫码注册，返回二维码信息。
pub async fn register_start(
    State(state): State<SharedState>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let reg = &state.dingtalk_register;
    let partition = state.seat.partition_or_public(&state.data_dir);
    reg.start(partition)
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
        "expires_in": expires_in,
    })))
}

/// POST /v1/channels/dingtalk/register/cancel：取消注册会话。
pub async fn register_cancel(State(state): State<SharedState>) -> Json<Value> {
    state.dingtalk_register.cancel();
    Json(json!({ "ok": true }))
}

/// GET /v1/channels/dingtalk/register/status：查询注册会话状态。
pub async fn register_status(State(state): State<SharedState>) -> Json<Value> {
    let st = state
        .dingtalk_register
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
        "app_id": st.app_id,
        "error": st.error,
        "expires_in": expires_in,
    }))
}

/// POST /v1/channels/dingtalk/remove：移除账号（停连接 + 删密钥 + 清配置并重建适配器）。
///
/// 与「暂停」（复用通用 `POST /v1/channels/{channel}/stop`，保留配置）相对：本端点
/// 彻底解绑，清空 channels.json 的 dingtalk 配置与 secrets 中的 client_secret，
/// 需重新扫码接入。
pub async fn remove(State(state): State<SharedState>) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = state.seat.partition_or_public(&state.data_dir);
    // 1) 停止长连接（未启动时报错可忽略）。
    if let Err(e) = state
        .channels
        .stop(ChannelKind::new(ChannelKind::DINGTALK))
        .await
    {
        tracing::debug!(%e, "dingtalk remove: stop non-running adapter (ignored)");
    }
    // 2) 删除密钥（不跨 await 持锁）。
    state
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove_in(&partition, DINGTALK_CLIENT_SECRET_KEY)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // 3) 清空 dingtalk 配置 → 落盘 + 重建适配器（set_config 内部完成）。
    let mut config = state.channels.config();
    config.dingtalk = None;
    let snapshot = ava_server::channels::ChannelSecrets::resolve(
        &partition,
        &state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    state.channels.set_config(config, &snapshot).await;
    tracing::info!("dingtalk remove: account removed, credentials cleared");
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
#[path = "channels_dingtalk_register_tests.rs"]
mod tests;
