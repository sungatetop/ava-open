//! 外部聊天渠道端点：配置读写、启停、测试、状态查询与微信扫码登录。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use ava_channel::adapter::wechat::WechatAdapter;
use ava_channel::adapter::ChannelConfig as ChannelConfigFile;
use ava_channel::adapter::ChannelError;
use ava_channel::model::ChannelKind;

use crate::SharedState;

/// 解析渠道名 → `ChannelKind`。
fn parse_channel(name: &str) -> Result<ChannelKind, (StatusCode, String)> {
    match name {
        "wechat" => Ok(ChannelKind::new(ChannelKind::WECHAT)),
        "dingtalk" => Ok(ChannelKind::new(ChannelKind::DINGTALK)),
        "feishu" => Ok(ChannelKind::new(ChannelKind::FEISHU)),
        _ => Err((StatusCode::BAD_REQUEST, format!("unknown channel: {name}"))),
    }
}

fn err(e: ChannelError) -> (StatusCode, String) {
    // ChannelError 的 Display 已含「认证失败:」等语义前缀，直接透传，避免双层包装。
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// 当前座位分区（未登录回退公共根）。
fn current_partition(state: &SharedState) -> ava_harness::transcript::UserPartition {
    state.seat.partition_or_public(&state.data_dir)
}

/// 渠道状态随用户分区收敛：登录/切号后首次触达渠道端点时，重载当前分区的
/// 配置与绑定并重建适配器（分区未变化时为 no-op）。所有渠道 handler 入口
/// 统一调用，防止跨账号读到上一账号的连接态。返回本次解析出的座位分区。
async fn ensure_partition(state: &SharedState) -> ava_harness::transcript::UserPartition {
    let partition = current_partition(state);
    let secrets = ava_server::channels::ChannelSecrets::resolve(
        &partition,
        &state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    state.channels.ensure_current_partition(&secrets).await;
    partition
}

/// GET /v1/channels：列出所有渠道及其启停/注册状态、能力矩阵。
pub async fn list_channels(State(state): State<SharedState>) -> Json<Value> {
    ensure_partition(&state).await;
    let channels = ["wechat", "dingtalk", "feishu"];
    let mut out = Vec::new();
    for name in channels {
        if let Ok(kind) = parse_channel(name) {
            out.push(ava_server::channels::channel_status(&state.channels, kind));
        }
    }
    Json(json!({ "channels": out }))
}

/// GET /v1/channels/config：读取渠道配置（非敏感字段）。
pub async fn get_config(State(state): State<SharedState>) -> Json<Value> {
    let partition = ensure_partition(&state).await;
    let config = state.channels.config();
    let secrets = ava_server::channels::ChannelSecrets::resolve(
        &partition,
        &state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    Json(ava_server::channels::config_to_json(&config, &secrets))
}

/// PUT /v1/channels/config：保存渠道配置（非敏感字段）并重建适配器。
pub async fn put_config(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = ensure_partition(&state).await;
    let config: ChannelConfigFile = serde_json::from_value(body)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid config: {e}")))?;
    let secrets = ava_server::channels::ChannelSecrets::resolve(
        &partition,
        &state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    state.channels.set_config(config, &secrets).await;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/channels/{channel}/secret：保存敏感凭据（token / secret）。
pub async fn set_channel_secret(
    State(state): State<SharedState>,
    Path(channel): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let kind = parse_channel(&channel)?;
    let partition = ensure_partition(&state).await;
    let value = body
        .get("value")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing value".to_string()))?;
    let key = match kind.as_str() {
        ChannelKind::WECHAT => "channel:wechat:token",
        ChannelKind::DINGTALK => "channel:dingtalk:client_secret",
        ChannelKind::FEISHU => "channel:feishu:app_secret",
        _ => unreachable!("parse_channel only accepts known names"),
    };
    {
        let mut secrets = state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        secrets
            .set_in(&partition, key, value)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    // 重建适配器以应用新凭据。
    let secrets = ava_server::channels::ChannelSecrets::resolve(
        &partition,
        &state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    state.channels.rebuild_adapters(&secrets).await;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/channels/{channel}/test：测试连接。
pub async fn test_channel(
    State(state): State<SharedState>,
    Path(channel): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let kind = parse_channel(&channel)?;
    ensure_partition(&state).await;
    state.channels.test(kind).await.map_err(err)?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/channels/{channel}/start：启动平台。
pub async fn start_channel(
    State(state): State<SharedState>,
    Path(channel): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let kind = parse_channel(&channel)?;
    ensure_partition(&state).await;
    state.channels.start(kind).await.map_err(err)?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/channels/{channel}/stop：停止平台。
pub async fn stop_channel(
    State(state): State<SharedState>,
    Path(channel): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let kind = parse_channel(&channel)?;
    ensure_partition(&state).await;
    state.channels.stop(kind).await.map_err(err)?;
    Ok(Json(json!({ "ok": true })))
}

/// GET /v1/channels/{channel}/status：查询平台状态。
pub async fn channel_status(
    State(state): State<SharedState>,
    Path(channel): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let kind = parse_channel(&channel)?;
    ensure_partition(&state).await;
    Ok(Json(ava_server::channels::channel_status(
        &state.channels,
        kind,
    )))
}

/// GET /v1/channels/wechat/qr：生成微信扫码二维码，后台启动登录轮询。
pub async fn wechat_qr(
    State(state): State<SharedState>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = ensure_partition(&state).await;
    let adapter = state
        .channels
        .adapter(ChannelKind::new(ChannelKind::WECHAT))
        .ok_or((StatusCode::NOT_FOUND, "wechat not registered".to_string()))?;
    let wechat = adapter.as_any().downcast_ref::<WechatAdapter>().ok_or((
        StatusCode::INTERNAL_SERVER_ERROR,
        "wechat downcast failed".to_string(),
    ))?;
    let (qrcode_id, scan_url) = wechat.get_qr_code().await.map_err(err)?;
    // 后台轮询登录状态；成功后持久化 token 并自动启动适配器。
    let wechat_clone = wechat.clone();
    let qid = qrcode_id.clone();
    let surl = scan_url.clone();
    let state_clone = Arc::clone(&state);
    tokio::spawn(async move {
        match wechat_clone.qr_login(qid, surl).await {
            Ok(token) => {
                // 持久化 token 到 secrets.json，下次启动自动加载。
                if let Err(e) = state_clone
                    .secrets
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .set_in(&partition, "channel:wechat:token", &token)
                {
                    tracing::warn!(%e, "wechat qr login: persist token failed");
                }
                // 持久化登录会话信息（base_url / ilink_user_id）到 channels.json：
                // 登录可能被分配到区域主机，不落盘会导致重启后轮询错误主机、消息丢失。
                let (base_url, ilink_user_id) = wechat_clone.login_info().await;
                state_clone
                    .channels
                    .persist_wechat_login(base_url.as_deref(), ilink_user_id.as_deref());
                // 自动启动微信适配器开始轮询。
                if let Err(e) = state_clone
                    .channels
                    .start(ChannelKind::new(ChannelKind::WECHAT))
                    .await
                {
                    tracing::warn!(%e, "wechat qr login: auto start failed");
                }
                tracing::info!("wechat qr login success, token persisted & adapter started");
            }
            Err(e) => {
                tracing::warn!(%e, "wechat qr login failed");
            }
        }
    });
    Ok(Json(
        json!({ "qrcode_id": qrcode_id, "scan_url": scan_url }),
    ))
}

/// GET /v1/channels/wechat/qr/status：查询微信扫码登录状态。
pub async fn wechat_qr_status(
    State(state): State<SharedState>,
) -> Result<Json<Value>, (StatusCode, String)> {
    ensure_partition(&state).await;
    let adapter = state
        .channels
        .adapter(ChannelKind::new(ChannelKind::WECHAT))
        .ok_or((StatusCode::NOT_FOUND, "wechat not registered".to_string()))?;
    let wechat = adapter.as_any().downcast_ref::<WechatAdapter>().ok_or((
        StatusCode::INTERNAL_SERVER_ERROR,
        "wechat downcast failed".to_string(),
    ))?;
    Ok(Json(wechat.get_qrcode_status().await))
}

/// POST /v1/channels/wechat/remove：移除账号（停连接 + 删 token + 清配置并重建适配器）。
///
/// 与「暂停」（通用 `POST /v1/channels/wechat/stop`，保留配置）相对：本端点
/// 彻底解绑，清空 channels.json 的 wechat 配置与 secrets 中的登录 token，
/// 需重新扫码接入。
pub async fn wechat_remove(
    State(state): State<SharedState>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = ensure_partition(&state).await;
    // 1) 停止长连接（未启动时报错可忽略）。
    if let Err(e) = state
        .channels
        .stop(ChannelKind::new(ChannelKind::WECHAT))
        .await
    {
        tracing::debug!(%e, "wechat remove: stop non-running adapter (ignored)");
    }
    // 2) 删除登录 token（不跨 await 持锁）。
    state
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove_in(&partition, "channel:wechat:token")
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // 3) 清空 wechat 配置 → 落盘 + 重建适配器（set_config 内部完成）。
    let mut config = state.channels.config();
    config.wechat = None;
    let snapshot = ava_server::channels::ChannelSecrets::resolve(
        &partition,
        &state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    state.channels.set_config(config, &snapshot).await;
    tracing::info!("wechat remove: account removed, credentials cleared");
    Ok(Json(json!({ "ok": true })))
}

/// GET /ws/events：升级 WS，订阅全局渠道事件流（sessions_changed / session_update）
/// 与全局浏览器命令流（browser_cmd_request）。
/// 桌面端维持常驻连接，收到事件后刷新会话列表 / 感知非当前会话的渠道新消息；
/// 无会话视图打开时经此通道接收内置浏览器命令（兜底投递）。
pub async fn events_ws_upgrade(
    State(state): State<SharedState>,
    ws: axum::extract::WebSocketUpgrade,
) -> axum::response::Response {
    let rx = state.channels.subscribe_events();
    let brx = state.sessions.subscribe_global_browser();
    // 回显 subprotocol（浏览器握手契约，见 session_ws_upgrade 注释）。
    ws.protocols(["ava"])
        .on_upgrade(move |socket| ava_server::ws::handle_global_events_ws(socket, rx, brx))
}
