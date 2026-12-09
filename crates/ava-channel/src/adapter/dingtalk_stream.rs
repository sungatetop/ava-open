//! 钉钉 Stream 连接可靠性层（自管连接）。
//!
//! 连接契约（详见 `ava/docs/ava-server/modules/channels/dingtalk-dsh-full-alignment.md` §2.1/§2.2）：
//! - 注册：仅订阅 robot 消息与卡片回调两个 CALLBACK topic（不订阅 EVENT `*`）；
//! - 心跳：10s 定时发 WS ping，`last_alive` 仅由 pong 刷新；>20s 无 pong → 重连；
//! - 重连触发：close 帧 / 读错误 / SYSTEM disconnect 协议帧 → 立即重连（不退避）；
//!   退避序列 `min(1000·2^attempt + rand·1000ms, 60s)`，仅作用于失败重试；
//! - 去重：磁盘 SeenStore 双键（`id:{msgId}` + `fp:sha256(会话+createAt+类型+内容)`），
//!   TTL 30min——网关对未 ack 消息每 2-3 分钟重投，重投可能跨重启或换 delivery id；
//!   处理完毕必须回 ACK（抑制重投）。
//!
//! 两处实现形态差异说明（行为等价，非缺口）：
//! - 15s 连接宽限（CONNECT_GRACE）防的是「readyState 尚未 OPEN 就做 socket
//!   检查」的事件循环时序；Rust 侧 `connect_async` 仅在 WebSocket 握手完成后
//!   返回，不存在「未 OPEN」可观测态，该宽限天然满足，不设独立常量；
//! - 「重连后立即重挂监听器」不适用：Rust 的读循环即监听器，重连后重新进入
//!   serve 循环即等价，不存在 pong 早于监听器到达的窗口。
//!
//! 目录约定：去重文件位于 `<AVA_HOME>/channels/dingtalk/seen_{client_id}.json`，
//! 根目录解析与 `ava_harness::transcript::data_dir` 同源（`AVA_HOME` 优先，缺省
//! `~/.ava-ai`）；本 crate 不得依赖 ava-transcript（分层约束），就地镜像。
//! 上层（ava-server）可经 `StreamDeps.seen_path` 覆盖为用户分区路径。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use tokio::sync::Mutex;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::protocol::Message as WsMessage;

use super::dingtalk::{emit, ensure_token, inject_dingtalk_media, learn_robot_code, markdown_summary, system_now_ms, DingTalkTarget};
use super::{ChannelError, SharedChannelEventTx};
use crate::model::ChannelKind;

/// 连接注册端点。
const REGISTER_URL: &str = "https://api.dingtalk.com/v1.0/gateway/connections/open";

/// robot 消息订阅 topic（CALLBACK）。
const TOPIC_ROBOT: &str = "/v1.0/im/bot/messages/get";
/// 卡片实例回调订阅 topic（CALLBACK）。
const TOPIC_CARD: &str = "/v1.0/card/instances/callback";

/// 心跳节奏（10s 一拍）。
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
/// 无 pong 超时阈值（两拍未达即重连）。
const TIMEOUT_THRESHOLD: Duration = Duration::from_secs(20);
/// 退避上限（含 jitter）。
const BACKOFF_CAP_MS: u64 = 60_000;
/// 去重记录 TTL（30min；网关 2-3 分钟重投窗口的宽裕上限）。
const SEEN_TTL_MS: u64 = 30 * 60 * 1000;

// --- 钉钉 Stream 协议结构（自 dingtalk.rs 迁入，属连接层） ---

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
struct Headers {
    #[serde(rename = "appId")]
    app_id: Option<String>,
    #[serde(rename = "connectionId")]
    connection_id: Option<String>,
    #[serde(rename = "contentType")]
    content_type: Option<String>,
    #[serde(rename = "messageId")]
    message_id: Option<String>,
    time: Option<String>,
    topic: Option<String>,
    #[serde(flatten)]
    extensions: Value,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct DingTalkMessage {
    #[serde(rename = "specVersion")]
    spec_version: String,
    #[serde(rename = "type")]
    msg_type: String,
    headers: Headers,
    data: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct AckMessage {
    code: u32,
    headers: Headers,
    message: String,
    data: String,
}

impl AckMessage {
    fn new_success(message_id: &str) -> Self {
        let headers = Headers {
            message_id: Some(message_id.to_string()),
            content_type: Some("application/json".to_string()),
            ..Headers::default()
        };
        Self {
            code: 200,
            headers,
            message: "OK".to_string(),
            data: "{\"response\": \"OK\"}".to_string(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct Subscription {
    #[serde(rename = "type")]
    sub_type: String,
    topic: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct RegisterRequest {
    #[serde(rename = "clientId")]
    client_id: String,
    #[serde(rename = "clientSecret")]
    client_secret: String,
    subscriptions: Vec<Subscription>,
    ua: String,
    #[serde(rename = "localIp")]
    local_ip: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct RegisterResponse {
    endpoint: String,
    ticket: String,
}

// --- 跨重启消息去重 ---

/// 跨重启的消息去重存储：内存 HashMap（key → 见到时刻 ms epoch）+ 每次判定
/// 后全量落盘（best-effort；落盘失败仅损失跨重启去重，进程内判定不受影响）。
/// 仅持久化摘要键，不含消息明文（绑定口令等一次性内容绝不落盘）。
struct SeenStore {
    path: PathBuf,
    map: HashMap<String, u64>,
}

impl SeenStore {
    /// 从磁盘装载；文件缺失/损坏一律从空表起步。
    fn open(path: PathBuf) -> Self {
        let map = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<HashMap<String, u64>>(&bytes).ok())
            .unwrap_or_default();
        Self { path, map }
    }

    /// 判定并登记：先按 TTL 清理过期键，再双键判重、登记全部键并落盘。
    /// 返回 `true` = 重复投递（调用方应抑制入站、仅回 ACK）。
    fn check_and_mark(&mut self, data: &Value, fallback_id: &str, now_ms: u64) -> bool {
        self.map
            .retain(|_, seen_at| now_ms.saturating_sub(*seen_at) <= SEEN_TTL_MS);
        let keys = seen_keys(data, fallback_id);
        let dup = keys.iter().any(|k| self.map.contains_key(k));
        for key in keys {
            self.map.insert(key, now_ms);
        }
        self.persist();
        dup
    }

    /// 落盘（best-effort）。
    fn persist(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(body) = serde_json::to_string(&self.map) {
            let _ = std::fs::write(&self.path, body);
        }
    }
}

/// 双键构造：`id:{msgId}`（缺省回退 delivery
/// messageId）+ `fp:sha256([conversationId, createAt, msgtype, content])`。
/// content 取值：text 消息取 `text.content`（缺省空串），其余取原始 `content`
/// 值（对象按 JSON 序列化；缺失按 null）——与 JS `JSON.stringify` 数组语义一致。
fn seen_keys(data: &Value, fallback_id: &str) -> Vec<String> {
    let mut keys = Vec::with_capacity(2);
    let msg_id = data["msgId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_id);
    if !msg_id.is_empty() {
        keys.push(format!("id:{msg_id}"));
    }
    let create_at = plain_string(&data["createAt"]).or_else(|| plain_string(&data["createTime"]));
    let conversation = data["conversationId"].as_str().filter(|s| !s.is_empty());
    if let (Some(create_at), Some(conversation)) = (create_at, conversation) {
        let content = if data["msgtype"].as_str() == Some("text") {
            Value::String(data["text"]["content"].as_str().unwrap_or_default().to_string())
        } else {
            data["content"].clone()
        };
        let fingerprint = Value::Array(vec![
            Value::String(conversation.to_string()),
            Value::String(create_at),
            Value::String(data["msgtype"].as_str().unwrap_or_default().to_string()),
            content,
        ]);
        let mut hasher = Sha256::new();
        hasher.update(fingerprint.to_string().as_bytes());
        keys.push(format!("fp:{:x}", hasher.finalize()));
    }
    keys
}

/// 标量取字符串（createAt 可能是字符串或毫秒数字）。
fn plain_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// 去重文件路径：`<数据根>/channels/dingtalk/seen_{client_id}.json`。
fn seen_store_path(client_id: &str) -> PathBuf {
    data_root().join("channels").join("dingtalk").join(format!("seen_{client_id}.json"))
}

/// 数据根目录：`AVA_HOME` 优先，缺省用户主目录下 `.ava-ai`（与
/// `ava_harness::transcript::data_dir` 同源镜像；本 crate 不得依赖该 crate）。
fn data_root() -> PathBuf {
    if let Ok(dir) = std::env::var("AVA_HOME") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ava-ai")
}

// --- 连接监督（自管连接） ---

/// Stream 监听任务共享依赖（由适配器装配）。
pub(super) struct StreamDeps {
    pub(super) client_id: String,
    pub(super) client_secret: String,
    pub(super) http: reqwest::Client,
    pub(super) token_cache: Arc<Mutex<Option<(String, Instant)>>>,
    pub(super) event_tx: SharedChannelEventTx,
    pub(super) robot_codes: Arc<Mutex<HashMap<String, DingTalkTarget>>>,
    /// markdown 直发标题（unsupported 回执 title 的 fallback）。
    pub(super) markdown_title: String,
    /// 去重缓存落盘路径覆盖（上层注入用户分区路径）；`None` = 默认全局数据根。
    pub(super) seen_path: Option<PathBuf>,
}

/// 单次连接内的退出路径。
enum ServeOutcome {
    /// shutdown 信号：关闭 socket 并退出监督循环。
    Shutdown,
    /// close 帧 / 读错误 / SYSTEM disconnect：立即重连（不退避）。
    ReconnectNow,
    /// 心跳超时（>20s 无 pong）：走重连（健康连接后首次为立即，失败后按退避）。
    ReconnectTimeout,
}

/// 退避序列：`min(1000·2^attempt + jitter_ms, 60s)`。
fn backoff_delay(attempt: u32, jitter_ms: u64) -> Duration {
    let exp = 1_u64.checked_shl(attempt.min(31)).unwrap_or(u64::MAX);
    let ms = 1000_u64
        .saturating_mul(exp)
        .saturating_add(jitter_ms)
        .min(BACKOFF_CAP_MS);
    Duration::from_millis(ms)
}

type WsStream = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;
type WsWrite = futures_util::stream::SplitSink<WsStream, WsMessage>;
type WsRead = futures_util::stream::SplitStream<WsStream>;

/// Stream 连接监督循环：注册 → 连接 → serve；断开按 outcome 重连，仅
/// shutdown 信号到达时返回（永不放弃重连）。连接失败按退避序列重试，
/// 每 10s 一拍的心跳驱动超时检测。
pub(super) async fn run(deps: StreamDeps, mut shutdown_rx: broadcast::Receiver<()>) {
    let seen_path = deps
        .seen_path
        .clone()
        .unwrap_or_else(|| seen_store_path(&deps.client_id));
    let mut seen = SeenStore::open(seen_path);
    // 连续失败计数（成功连接即清零）；驱动失败重试的退避序列。
    let mut attempts: u32 = 0;
    loop {
        if shutdown_rx.try_recv().is_ok() {
            return;
        }
        match connect_once(&deps).await {
            Ok((write, mut read)) => {
                attempts = 0;
                match serve(&deps, &mut seen, write, &mut read, &mut shutdown_rx).await {
                    ServeOutcome::Shutdown => return,
                    // close/SYSTEM 触发的立即重连（零延迟）；
                    // 健康连接后的心跳超时重连同样立即执行（attempts=0 不退避）。
                    ServeOutcome::ReconnectNow | ServeOutcome::ReconnectTimeout => {}
                }
            }
            Err(e) => {
                attempts += 1;
                let delay = backoff_delay(attempts, rand::random::<u64>() % 1000);
                tracing::warn!(%e, attempt = attempts, delay_ms = delay.as_millis() as u64, "dingtalk stream connect failed, backing off");
                tokio::time::sleep(delay).await;
            }
        }
    }
}

/// 注册连接并完成 WebSocket 握手。
async fn connect_once(deps: &StreamDeps) -> Result<(WsWrite, WsRead), ChannelError> {
    let (endpoint, ticket) = register_stream(&deps.http, &deps.client_id, &deps.client_secret).await?;
    let ws_url = format!("{endpoint}?ticket={ticket}");
    tracing::debug!(%ws_url, "dingtalk connecting");
    let (stream, _) = connect_async(&ws_url)
        .await
        .map_err(|e| ChannelError::Network(format!("ws connect: {e}")))?;
    Ok(stream.split())
}

/// 注册 Stream 连接：仅订阅 robot 消息与卡片回调，不订阅 EVENT `*`。
async fn register_stream(
    http: &reqwest::Client,
    client_id: &str,
    client_secret: &str,
) -> Result<(String, String), ChannelError> {
    // local_ip 探测：SDK 契约字段，探测失败回退 127.0.0.1。
    let local_ip = match std::net::UdpSocket::bind("0.0.0.0:0") {
        Ok(socket) => {
            if socket.connect("8.8.8.8:80").is_ok() {
                socket
                    .local_addr()
                    .map(|addr| addr.ip().to_string())
                    .unwrap_or_else(|_| "127.0.0.1".to_string())
            } else {
                "127.0.0.1".to_string()
            }
        }
        Err(_) => "127.0.0.1".to_string(),
    };
    let request = RegisterRequest {
        client_id: client_id.to_string(),
        client_secret: client_secret.to_string(),
        subscriptions: vec![
            Subscription {
                sub_type: "CALLBACK".to_string(),
                topic: TOPIC_ROBOT.to_string(),
            },
            Subscription {
                sub_type: "CALLBACK".to_string(),
                topic: TOPIC_CARD.to_string(),
            },
        ],
        ua: "dingtalk-sdk-python/v0.24.3-union".to_string(),
        local_ip,
    };
    let resp = http
        .post(REGISTER_URL)
        .header(
            "User-Agent",
            "DingTalkStream/1.0 SDK/0.24.3 Rust (+https://github.com/open-dingtalk/dingtalk-stream-sdk-python)",
        )
        .header("Accept", "application/json")
        .json(&request)
        .send()
        .await
        .map_err(|e| ChannelError::Network(format!("register stream: {e}")))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_else(|_| "unknown body".to_string());
        return Err(ChannelError::Platform(format!(
            "register failed status={status}: {text}"
        )));
    }
    let reg: RegisterResponse = resp
        .json()
        .await
        .map_err(|e| ChannelError::Platform(format!("parse register response: {e}")))?;
    Ok((reg.endpoint, reg.ticket))
}

/// 单连接服务循环：心跳（10s ping，仅 pong 刷新存活）+ 帧处理 + shutdown。
async fn serve(
    deps: &StreamDeps,
    seen: &mut SeenStore,
    mut write: WsWrite,
    read: &mut WsRead,
    shutdown_rx: &mut broadcast::Receiver<()>,
) -> ServeOutcome {
    let mut last_alive = Instant::now();
    // 首拍延后一个周期。
    let mut heartbeat = tokio::time::interval_at(
        (Instant::now() + HEARTBEAT_INTERVAL).into(),
        HEARTBEAT_INTERVAL,
    );
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                if last_alive.elapsed() > TIMEOUT_THRESHOLD {
                    tracing::warn!(
                        silent_ms = last_alive.elapsed().as_millis() as u64,
                        "dingtalk stream heartbeat timeout, reconnecting"
                    );
                    return ServeOutcome::ReconnectTimeout;
                }
                if let Err(e) = write.send(WsMessage::Ping(vec![].into())).await {
                    tracing::debug!(%e, "dingtalk stream ping failed");
                    return ServeOutcome::ReconnectNow;
                }
            }
            msg = read.next() => match msg {
                Some(Ok(WsMessage::Text(text))) => match handle_text_frame(deps, seen, &text).await {
                    FrameOutcome::Ack(ack) => {
                        if let Err(e) = write.send(WsMessage::Text(ack.into())).await {
                            tracing::debug!(%e, "dingtalk stream ack send failed");
                            return ServeOutcome::ReconnectNow;
                        }
                    }
                    FrameOutcome::SystemDisconnect => {
                        tracing::info!("dingtalk stream: server requested disconnect, reconnecting now");
                        return ServeOutcome::ReconnectNow;
                    }
                    FrameOutcome::None => {}
                },
                // last_alive 仅由 pong 刷新（其他任何帧不刷新）。
                Some(Ok(WsMessage::Pong(_))) => {
                    last_alive = Instant::now();
                }
                Some(Ok(WsMessage::Ping(payload))) => {
                    let _ = write.send(WsMessage::Pong(payload)).await;
                }
                Some(Ok(WsMessage::Close(_))) => {
                    tracing::info!("dingtalk stream closed by server, reconnecting now");
                    return ServeOutcome::ReconnectNow;
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => {
                    tracing::warn!(%e, "dingtalk stream read error, reconnecting now");
                    return ServeOutcome::ReconnectNow;
                }
                None => return ServeOutcome::ReconnectNow,
            },
            _ = shutdown_rx.recv() => {
                let _ = write.close().await;
                return ServeOutcome::Shutdown;
            }
        }
    }
}

/// 入站帧处理结果。
enum FrameOutcome {
    /// 需回写的 ACK JSON。
    Ack(String),
    /// SYSTEM disconnect 协议帧：服务端要求立即重连。
    SystemDisconnect,
    /// 无需动作。
    None,
}

/// 解析并分发入站帧：SYSTEM 协议帧 → 重连信号；CALLBACK 帧 → 去重 →
/// 媒体注入 → 目标学习 → 事件桥接 → ACK。所有 CALLBACK 帧最终都回 ACK
///（处理异常也 ack，重投风险由去重吸收）。
async fn handle_text_frame(deps: &StreamDeps, seen: &mut SeenStore, text: &str) -> FrameOutcome {
    let Ok(raw) = serde_json::from_str::<Value>(text) else {
        tracing::debug!("dingtalk stream: non-JSON frame ignored");
        return FrameOutcome::None;
    };
    // SYSTEM/disconnect 是服务端要求客户端重连的协议消息（LB/实例切换）。
    if raw["type"].as_str() == Some("SYSTEM") && raw["headers"]["topic"].as_str() == Some("disconnect")
    {
        return FrameOutcome::SystemDisconnect;
    }
    let Ok(msg) = serde_json::from_value::<DingTalkMessage>(raw) else {
        tracing::debug!("dingtalk stream: unparseable frame ignored");
        return FrameOutcome::None;
    };
    let message_id = msg.headers.message_id.clone().unwrap_or_default();
    if msg.msg_type != "CALLBACK" {
        return ack_frame(&message_id);
    }
    let Ok(mut val) = serde_json::to_value(&msg) else {
        return ack_frame(&message_id);
    };
    // 仅 robot 消息 topic 做网关重投去重与入站防御（卡片回调不判重；
    // 卡片回调数据无会话形态语义，不适用防御归一化）。
    if msg.headers.topic.as_deref() == Some(TOPIC_ROBOT) {
        let mut data = val["data"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .unwrap_or(Value::Null);
        let now_ms = system_now_ms().max(0) as u64;
        if seen.check_and_mark(&data, &message_id, now_ms) {
            tracing::info!(
                msg_id = data["msgId"].as_str().unwrap_or(""),
                create_at = data["createAt"].as_str().unwrap_or("?"),
                "dingtalk duplicate delivery suppressed"
            );
            return ack_frame(&message_id);
        }
        // 入站防御：convType 严格化、content
        // 双形态、richText 拆解、unsupported 回执。丢弃/回执路径仍 ACK
        //（处理异常也 ack，重投风险由去重吸收）。
        match normalize_inbound_shape(&mut data) {
            InboundDefense::Continue => {
                val["data"] = Value::String(data.to_string());
            }
            InboundDefense::Drop => {
                tracing::debug!(
                    msg_id = data["msgId"].as_str().unwrap_or(""),
                    "dingtalk unsupported inbound conversation type"
                );
                return ack_frame(&message_id);
            }
            InboundDefense::Unsupported => {
                send_unsupported_receipt(deps, &data).await;
                return ack_frame(&message_id);
            }
        }
    }
    // 入站媒体：emit 前下载并注入 `ava_attachments`（失败静默，消息保留
    // 占位文本链路）；随后学习出站目标信息（robotCode/会话形态/webhook）。
    inject_dingtalk_media(
        &deps.http,
        &deps.client_id,
        &deps.client_secret,
        &deps.token_cache,
        &mut val,
    )
    .await;
    learn_robot_code(&deps.robot_codes, &deps.client_id, &val).await;
    emit(&deps.event_tx, (ChannelKind::new(ChannelKind::DINGTALK), val));
    ack_frame(&message_id)
}

/// 入站防御结果。
enum InboundDefense {
    /// 归一化完成，继续入站（媒体注入 → 学习 → 事件桥接）。
    Continue,
    /// 会话形态不支持（conversationType 非 '1'/'2'）：静默丢弃（仅 ACK，
    /// 无回执）。
    Drop,
    /// 无文本且无可处理媒体：经 sessionWebhook 回执提示后丢弃
    ///（无 webhook 时静默）。
    Unsupported,
}

/// 入站 data 防御归一化：
/// - `conversationType` 严格 '1'（单聊）/'2'（群聊），其他丢弃；
/// - `content` 双形态防御：JSON 字符串解析为对象（解析失败视同缺失）；
/// - richText：文本 parts（trim 后 '\n' 连接）归一为单项、图片
///   downloadCode 收敛为 `content.downloadCodes`（原序），供媒体注入多图
///   下载与运行时统一提取；
/// - 可处理性判定：有文本（text 内容 / 语音识别转写 / richText 文本）或有
///   下载码即继续；具备媒体下载能力，仅「无文本且无下载码」才回执。
fn normalize_inbound_shape(data: &mut Value) -> InboundDefense {
    let conv = data["conversationType"].as_str().unwrap_or("");
    if conv != "1" && conv != "2" {
        return InboundDefense::Drop;
    }
    // content 双形态：JSON 字符串 → 对象（解析失败视同缺失）。
    if let Some(s) = data["content"].as_str() {
        data["content"] = serde_json::from_str::<Value>(s).unwrap_or(Value::Null);
    }
    // 归一化写回要求 content 为对象：其余标量/数组形态视同缺失，同型
    // 降级为空对象。
    if !data["content"].is_object() && !data["content"].is_null() {
        data["content"] = json!({});
    }
    let msgtype = data["msgtype"].as_str().unwrap_or("text").to_string();
    let download_code = || -> bool {
        data["content"]["downloadCode"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    };
    let (mut has_text, mut has_media) = (false, false);
    match msgtype.as_str() {
        "text" => {
            let text = data["text"]["content"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            has_text = !text.is_empty();
            if !data["text"].is_object() {
                data["text"] = json!({});
            }
            // 入站文本 trim 后转发。
            data["text"]["content"] = json!(text);
        }
        "richText" => {
            let Some(items) = data["content"]["richText"].as_array() else {
                return InboundDefense::Unsupported;
            };
            let mut texts: Vec<String> = Vec::new();
            let mut codes: Vec<String> = Vec::new();
            for item in items {
                if let Some(t) = item["text"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    texts.push(t.to_string());
                }
                if let Some(c) = item["downloadCode"].as_str().filter(|s| !s.is_empty()) {
                    codes.push(c.to_string());
                }
            }
            has_text = !texts.is_empty();
            has_media = !codes.is_empty();
            // 文本单项化：下游提取按 parts 顺序连接，单项形态即 trim 后
            // 以 '\n' 连接的语义；多图码表供媒体注入。
            data["content"]["richText"] = json!([{ "text": texts.join("\n") }]);
            if !codes.is_empty() {
                data["content"]["downloadCodes"] = json!(codes);
            }
        }
        "picture" => has_media = download_code(),
        "audio" => {
            // 语音有官方 ASR 转写即有正文；无转写但有下载码走媒体链路。
            has_text = data["content"]["recognition"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty());
            has_media = download_code();
        }
        "video" | "file" => has_media = download_code(),
        _ => {}
    }
    if !has_text && !has_media {
        return InboundDefense::Unsupported;
    }
    InboundDefense::Continue
}

/// unsupported 回执文案（文件/语音/视频
/// 中文名与差异化行动指引，其余类型给原始类型名）。
fn unsupported_receipt_text(msgtype: &str) -> String {
    let (name, action) = match msgtype {
        "file" => ("文件", "粘贴关键内容"),
        "audio" => ("语音", "描述"),
        "video" => ("视频", "描述"),
        other => return format!("📎 暂不支持处理 该类型（{other}）消息，请用文字描述。"),
    };
    format!("📎 暂不支持处理 {name}消息，请用文字{action}。")
}

/// unsupported 回执：经入站 sessionWebhook 发 markdown（title 取正文摘要、
/// 回退 markdownTitle；无 webhook / token 失败 / 发送失败均静默——回执是
/// 尽力而为的通知，不阻断 ACK）。
async fn send_unsupported_receipt(deps: &StreamDeps, data: &Value) {
    let msgtype = data["msgtype"].as_str().unwrap_or("unknown").to_string();
    tracing::info!(%msgtype, "dingtalk unsupported inbound shape, sending receipt");
    let Some(webhook) = data["sessionWebhook"].as_str().filter(|s| !s.is_empty()) else {
        return;
    };
    let text = unsupported_receipt_text(&msgtype);
    let Ok(token) =
        ensure_token(&deps.http, &deps.client_id, &deps.client_secret, &deps.token_cache).await
    else {
        tracing::debug!("dingtalk unsupported receipt: token failed");
        return;
    };
    let body = json!({
        "msgtype": "markdown",
        "markdown": {
            "title": markdown_summary(&text, &deps.markdown_title),
            "text": text,
        },
    });
    match deps
        .http
        .post(webhook)
        .header("x-acs-dingtalk-access-token", &token)
        .json(&body)
        .timeout(Duration::from_secs(5))
        .send()
        .await
    {
        Ok(resp) if !resp.status().is_success() => {
            tracing::debug!(status = %resp.status(), "dingtalk unsupported receipt failed");
        }
        Err(e) => tracing::debug!(%e, "dingtalk unsupported receipt error"),
        _ => {}
    }
}

/// 构造 ACK 回执。
fn ack_frame(message_id: &str) -> FrameOutcome {
    match serde_json::to_string(&AckMessage::new_success(message_id)) {
        Ok(body) => FrameOutcome::Ack(body),
        Err(_) => FrameOutcome::None,
    }
}

#[cfg(test)]
#[path = "dingtalk_stream_tests.rs"]
mod tests;
