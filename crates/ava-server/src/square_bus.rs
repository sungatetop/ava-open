//! ava_square WS 总线客户端（群聊消息通道）。
//!
//! 与 ava_square 建立长连接（AES-GCM 加密握手认证）、按需订阅 topic、发布
//! 群消息/事件、心跳保活、断线自动重连（指数退避），并提供群历史与离线
//! 邮箱补拉。入站广播帧统一解析为 [`BusEvent`] 经 broadcast 通道分发给
//! 上层（[`crate::group_chat::GroupChatService`]）。
//!
//! 协议对齐 ava_square `websocket` 模块：
//! - 握手：`{"type":"auth","agent_id","payload","iv"}`（payload 为 AES-256-GCM
//!   加密的 `{agent_id, timestamp, nonce}` JSON，密钥 = square `websocket_key`）；
//! - 业务帧：`subscribe` / `unsubscribe` / `publish` / `heartbeat` /
//!   `pull_group_history` / `mailbox_pull`，应答帧带 `type` 字段；
//! - 广播帧（无 `type` 字段）形如 square 的 `WebSocketMessage`：
//!   `{id, timestamp, topic, event_type, publisher_id, payload, ...}`。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::{engine::general_purpose, Engine as _};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::sync::{broadcast, oneshot, watch, Mutex};
use tokio_tungstenite::tungstenite::Message as WsFrame;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type WsStream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
type WsSink = futures_util::stream::SplitSink<WsStream, WsFrame>;
type WsSource = futures_util::stream::SplitStream<WsStream>;

/// 补拉应答器集合（`Result<Vec<Value>, String>` 帧）。
type PendingReplies = Vec<oneshot::Sender<Result<Vec<Value>, String>>>;

/// 广场总线入站事件（square 广播给本实例的帧，去掉协议外壳）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusEvent {
    /// 广播 topic（如 `chat.group.{id}` / `chat.message.{instance_id}`）。
    pub topic: String,
    /// 事件类型（envelope 的 `event_type`，如 `group.message` / `group.invitation`）。
    pub event_type: String,
    /// 发布者实例 id。
    pub publisher_id: String,
    /// square 帧时间戳（Unix 秒）。
    pub timestamp: i64,
    /// envelope 内层 payload（业务消息体）。
    pub payload: Value,
}

/// 发布/订阅/补拉命令（客户端句柄 → 连接运行时）。
enum BusCommand {
    Subscribe {
        topics: Vec<String>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Unsubscribe {
        topics: Vec<String>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Publish {
        topic: String,
        payload: Value,
        reply: oneshot::Sender<Result<usize, String>>,
    },
    PullGroupHistory {
        group_id: String,
        limit: u32,
        reply: oneshot::Sender<Result<Vec<Value>, String>>,
    },
    PullMailbox {
        reply: oneshot::Sender<Result<Vec<Value>, String>>,
    },
}

/// 在途请求应答器（按 topic / group_id 归位 `*_response` 帧）。
#[derive(Default)]
struct Pending {
    publish: HashMap<String, Vec<oneshot::Sender<Result<usize, String>>>>,
    history: HashMap<String, PendingReplies>,
    mailbox: PendingReplies,
}

/// AES-256-GCM 加密器（对齐 square `EncryptionManager`：随机 12 字节 nonce，
/// 返回 base64(密文) 与 base64(nonce)）。
struct BusCipher {
    cipher: Aes256Gcm,
}

impl BusCipher {
    fn new(key: &[u8]) -> Self {
        Self {
            cipher: Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key)),
        }
    }

    fn encrypt(&self, plaintext: &str) -> Result<(String, String), String> {
        let mut nonce_bytes = [0u8; 12];
        use rand::RngCore;
        rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = self
            .cipher
            .encrypt(nonce, plaintext.as_bytes())
            .map_err(|_| "bus cipher encrypt failed".to_string())?;
        Ok((
            general_purpose::STANDARD.encode(ciphertext),
            general_purpose::STANDARD.encode(nonce_bytes),
        ))
    }
}

/// 广场 WS 总线客户端句柄（Clone 共享同一连接运行时）。
#[derive(Clone)]
pub struct SquareBusClient {
    agent_id: String,
    cmd_tx: mpsc::UnboundedSender<BusCommand>,
    events_tx: broadcast::Sender<BusEvent>,
    status_rx: watch::Receiver<bool>,
}

impl SquareBusClient {
    /// 创建客户端并拉起连接运行时（自动重连）。
    ///
    /// `agent_token` 为广场注册令牌（与 REST 注册面同一密钥），
    /// 握手 auth 帧里携带，广场校验通过才 `mark_online`。
    pub fn start(
        registry_url: &str,
        agent_id: &str,
        websocket_key: &str,
        agent_token: &str,
    ) -> Self {
        let ws_url = format!(
            "{}/ws/v1/connect",
            registry_url.trim_end_matches('/').replacen("http", "ws", 1)
        );
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (events_tx, _) = broadcast::channel(1024);
        let (status_tx, status_rx) = watch::channel(false);
        let client = Self {
            agent_id: agent_id.to_string(),
            cmd_tx,
            events_tx: events_tx.clone(),
            status_rx,
        };
        let runtime = BusRuntime {
            ws_url,
            agent_id: agent_id.to_string(),
            cipher: BusCipher::new(websocket_key.as_bytes()),
            agent_token: agent_token.to_string(),
            cmd_rx,
            events_tx,
            status_tx,
            desired: Arc::new(Mutex::new(HashSet::new())),
            pending: Arc::new(Mutex::new(Pending::default())),
        };
        tokio::spawn(runtime.run());
        client
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    /// 当前长连接是否在线。
    pub fn is_connected(&self) -> bool {
        *self.status_rx.borrow()
    }

    /// 订阅入站广播事件流。
    pub fn subscribe_events(&self) -> broadcast::Receiver<BusEvent> {
        self.events_tx.subscribe()
    }

    /// 连接状态 watch 通道（上层监听上线沿以触发对账）。
    pub(crate) fn status_receiver(&self) -> watch::Receiver<bool> {
        self.status_rx.clone()
    }

    /// 订阅 topic（离线时也会记入期望集，重连后自动生效）。
    pub async fn subscribe(&self, topics: Vec<String>) -> Result<(), String> {
        if topics.is_empty() {
            return Ok(());
        }
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BusCommand::Subscribe { topics, reply: tx })
            .map_err(|_| "square bus runtime stopped".to_string())?;
        await_reply(rx).await
    }

    /// 退订 topic。
    pub async fn unsubscribe(&self, topics: Vec<String>) -> Result<(), String> {
        if topics.is_empty() {
            return Ok(());
        }
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BusCommand::Unsubscribe { topics, reply: tx })
            .map_err(|_| "square bus runtime stopped".to_string())?;
        await_reply(rx).await
    }

    /// 发布消息到 topic；成功返回广播到的实例数（0 表示仅 square 存档/邮箱兜底）。
    pub async fn publish(&self, topic: &str, payload: Value) -> Result<usize, String> {
        if !self.is_connected() {
            return Err("square bus not connected".to_string());
        }
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BusCommand::Publish {
                topic: topic.to_string(),
                payload,
                reply: tx,
            })
            .map_err(|_| "square bus runtime stopped".to_string())?;
        let result = timeout_value(rx).await?;
        match result {
            Ok(recipients) => Ok(recipients),
            Err(e) => Err(e),
        }
    }

    /// 拉取群历史（最近 `limit` 条，时间升序）。元素为 square 存档帧 JSON。
    pub async fn pull_group_history(
        &self,
        group_id: &str,
        limit: u32,
    ) -> Result<Vec<Value>, String> {
        if !self.is_connected() {
            return Err("square bus not connected".to_string());
        }
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BusCommand::PullGroupHistory {
                group_id: group_id.to_string(),
                limit,
                reply: tx,
            })
            .map_err(|_| "square bus runtime stopped".to_string())?;
        timeout_value(rx).await?
    }

    /// 拉取离线邮箱（invitation 等离线期间的私信投递）。元素为 square 存档帧 JSON。
    pub async fn pull_mailbox(&self) -> Result<Vec<Value>, String> {
        if !self.is_connected() {
            return Err("square bus not connected".to_string());
        }
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BusCommand::PullMailbox { reply: tx })
            .map_err(|_| "square bus runtime stopped".to_string())?;
        timeout_value(rx).await?
    }
}

/// 等待带结果应答（10s 超时）。
async fn timeout_value<T>(
    rx: oneshot::Receiver<Result<T, String>>,
) -> Result<Result<T, String>, String> {
    match tokio::time::timeout(Duration::from_secs(10), rx).await {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(_)) => Err("square bus runtime dropped reply".to_string()),
        Err(_) => Err("square bus request timed out".to_string()),
    }
}

/// 等待无值应答（10s 超时）。
async fn await_reply(rx: oneshot::Receiver<Result<(), String>>) -> Result<(), String> {
    timeout_value(rx).await?
}

/// 连接运行时：重连循环 + 会话主循环。
struct BusRuntime {
    ws_url: String,
    agent_id: String,
    cipher: BusCipher,
    agent_token: String,
    cmd_rx: mpsc::UnboundedReceiver<BusCommand>,
    events_tx: broadcast::Sender<BusEvent>,
    status_tx: watch::Sender<bool>,
    desired: Arc<Mutex<HashSet<String>>>,
    pending: Arc<Mutex<Pending>>,
}

impl BusRuntime {
    async fn run(mut self) {
        let mut backoff = Duration::from_secs(2);
        loop {
            if self.cmd_rx.is_closed() {
                return;
            }
            match self.connect_and_auth().await {
                Ok((sink, stream)) => {
                    backoff = Duration::from_secs(2);
                    let _ = self.status_tx.send(true);
                    tracing::info!(agent_id = %self.agent_id, "square bus connected");
                    session(&mut self, sink, stream).await;
                    let _ = self.status_tx.send(false);
                    self.fail_all_pending("square bus connection lost").await;
                    tracing::warn!("square bus disconnected, will reconnect");
                }
                Err(e) => {
                    tracing::warn!(error = %e, "square bus connect failed");
                }
            }
            // 断开窗口：消化命令（订阅记入期望集并确认；发布/补拉快速失败），
            // 同时按退避等待重连。
            self.drain_offline(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    }

    /// 建立连接并完成加密握手认证，返回拆分后的读写两端。
    async fn connect_and_auth(&self) -> Result<(WsSink, WsSource), String> {
        let (ws, _) = connect_async(&self.ws_url)
            .await
            .map_err(|e| format!("ws connect: {e}"))?;
        let (mut sink, mut stream) = ws.split();

        let auth_payload = json!({
            "agent_id": self.agent_id,
            "timestamp": chrono::Utc::now().timestamp(),
            "nonce": uuid::Uuid::new_v4().to_string(),
            "token": self.agent_token,
        });
        let (payload_b64, iv_b64) = self.cipher.encrypt(auth_payload.to_string().as_str())?;
        sink.send(WsFrame::Text(
            json!({
                "type": "auth",
                "agent_id": self.agent_id,
                "payload": payload_b64,
                "iv": iv_b64,
            })
            .to_string()
            .into(),
        ))
        .await
        .map_err(|e| format!("ws send auth: {e}"))?;

        // 等待 auth_response（最长 10s），期间忽略其他帧。
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(10), stream.next())
                .await
                .map_err(|_| "auth timed out".to_string())?
                .ok_or("ws closed during auth")?
                .map_err(|e| format!("ws auth error: {e}"))?;
            let WsFrame::Text(text) = frame else {
                continue;
            };
            let value: Value =
                serde_json::from_str(&text).map_err(|e| format!("bad auth frame: {e}"))?;
            if value.get("type").and_then(Value::as_str) != Some("auth_response") {
                continue;
            }
            if value
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Ok((sink, stream));
            }
            return Err(format!(
                "auth rejected: {}",
                value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
            ));
        }
    }

    /// 断开窗口：快速失败发布/补拉命令；订阅记入期望集。
    async fn drain_offline(&mut self, backoff: Duration) {
        let deadline = tokio::time::Instant::now() + backoff;
        loop {
            let wait = deadline.saturating_duration_since(tokio::time::Instant::now());
            if wait.is_zero() {
                return;
            }
            match tokio::time::timeout(wait, self.cmd_rx.recv()).await {
                Err(_) => return, // 退避到期
                Ok(None) => return,
                Ok(Some(cmd)) => match cmd {
                    BusCommand::Subscribe { topics, reply } => {
                        self.desired.lock().await.extend(topics);
                        let _ = reply.send(Ok(()));
                    }
                    BusCommand::Unsubscribe { topics, reply } => {
                        let mut desired = self.desired.lock().await;
                        for t in topics {
                            desired.remove(&t);
                        }
                        let _ = reply.send(Ok(()));
                    }
                    BusCommand::Publish { reply, .. } => {
                        let _ = reply.send(Err("square bus not connected".to_string()));
                    }
                    BusCommand::PullGroupHistory { reply, .. }
                    | BusCommand::PullMailbox { reply } => {
                        let _ = reply.send(Err("square bus not connected".to_string()));
                    }
                },
            }
        }
    }

    async fn fail_all_pending(&self, reason: &str) {
        let mut pending = self.pending.lock().await;
        for (_, slots) in pending.publish.drain() {
            for reply in slots {
                let _ = reply.send(Err(reason.to_string()));
            }
        }
        for (_, slots) in pending.history.drain() {
            for reply in slots {
                let _ = reply.send(Err(reason.to_string()));
            }
        }
        for reply in pending.mailbox.drain(..) {
            let _ = reply.send(Err(reason.to_string()));
        }
    }
}

/// 会话主循环：客户端命令 / 入站帧 / 心跳。返回即视为断开。
async fn session(runtime: &mut BusRuntime, mut sink: WsSink, mut stream: WsSource) {
    // 重连后自动恢复期望订阅。
    let topics: Vec<String> = runtime.desired.lock().await.iter().cloned().collect();
    if !topics.is_empty()
        && sink
            .send(WsFrame::Text(
                json!({ "type": "subscribe", "topics": topics })
                    .to_string()
                    .into(),
            ))
            .await
            .is_err()
    {
        return;
    }

    let mut heartbeat = tokio::time::interval(Duration::from_secs(20));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            cmd = runtime.cmd_rx.recv() => {
                let Some(cmd) = cmd else { return; };
                if handle_command(cmd, &runtime.desired, &runtime.pending, &mut sink).await {
                    return; // 客户端句柄全部关闭
                }
            }
            frame = stream.next() => {
                match frame {
                    Some(Ok(WsFrame::Text(text))) => {
                        handle_frame(&text, &runtime.pending, &runtime.events_tx).await;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        tracing::warn!(error = %e, "square bus frame error");
                        return;
                    }
                    None => return,
                }
            }
            _ = heartbeat.tick() => {
                let frame = json!({
                    "type": "heartbeat",
                    "agent_id": runtime.agent_id,
                    "timestamp": chrono::Utc::now().timestamp(),
                    "status": "active",
                });
                if sink.send(WsFrame::Text(frame.to_string().into())).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// 处理客户端命令；返回 true 表示命令通道已关闭（运行时应退出）。
async fn handle_command(
    cmd: BusCommand,
    desired: &Arc<Mutex<HashSet<String>>>,
    pending: &Arc<Mutex<Pending>>,
    sink: &mut WsSink,
) -> bool {
    let frame_text = match cmd {
        BusCommand::Subscribe { topics, reply } => {
            desired.lock().await.extend(topics.iter().cloned());
            let _ = reply.send(Ok(()));
            json!({ "type": "subscribe", "topics": topics }).to_string()
        }
        BusCommand::Unsubscribe { topics, reply } => {
            {
                let mut wanted = desired.lock().await;
                for t in &topics {
                    wanted.remove(t);
                }
            }
            let _ = reply.send(Ok(()));
            json!({ "type": "unsubscribe", "topics": topics }).to_string()
        }
        BusCommand::Publish {
            topic,
            payload,
            reply,
        } => {
            pending
                .lock()
                .await
                .publish
                .entry(topic.clone())
                .or_default()
                .push(reply);
            json!({ "type": "publish", "topic": topic, "payload": payload }).to_string()
        }
        BusCommand::PullGroupHistory {
            group_id,
            limit,
            reply,
        } => {
            pending
                .lock()
                .await
                .history
                .entry(group_id.clone())
                .or_default()
                .push(reply);
            json!({ "type": "pull_group_history", "group_id": group_id, "limit": limit })
                .to_string()
        }
        BusCommand::PullMailbox { reply } => {
            pending.lock().await.mailbox.push(reply);
            json!({ "type": "mailbox_pull" }).to_string()
        }
    };
    if sink.send(WsFrame::Text(frame_text.into())).await.is_err() {
        return true;
    }
    false
}

/// 处理入站帧：应答帧归位 pending；广播帧分发事件。
async fn handle_frame(
    text: &str,
    pending: &Arc<Mutex<Pending>>,
    events_tx: &broadcast::Sender<BusEvent>,
) {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return;
    };
    match value.get("type").and_then(Value::as_str).unwrap_or("") {
        "publish_response" => {
            let topic = value
                .get("topic")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let recipients = value.get("recipients").and_then(Value::as_u64).unwrap_or(0) as usize;
            let mut pending = pending.lock().await;
            if let Some(slots) = pending.publish.get_mut(&topic) {
                if !slots.is_empty() {
                    let _ = slots.remove(0).send(Ok(recipients));
                }
            }
        }
        "pull_group_history_response" => {
            let group_id = value
                .get("group_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let result = if value
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                Ok(value
                    .get("messages")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default())
            } else {
                Err(value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("history pull failed")
                    .to_string())
            };
            let mut pending = pending.lock().await;
            if let Some(slots) = pending.history.get_mut(&group_id) {
                if !slots.is_empty() {
                    let _ = slots.remove(0).send(result);
                }
            }
        }
        "mailbox_pull_response" => {
            let result = if value
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                Ok(value
                    .get("messages")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default())
            } else {
                Err(value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("mailbox pull failed")
                    .to_string())
            };
            let reply = pending.lock().await.mailbox.pop();
            if let Some(reply) = reply {
                let _ = reply.send(result);
            }
        }
        // 心跳/订阅确认/认证应答无需处理。
        "heartbeat_ack" | "subscribe_response" | "unsubscribe_response" | "auth_response" => {}
        // 广播帧：{id, timestamp, topic, event_type, publisher_id, payload, ...}
        _ => {
            let Some(topic) = value.get("topic").and_then(Value::as_str) else {
                return;
            };
            let payload = value.get("payload").cloned().unwrap_or(Value::Null);
            let (event_type, inner) = envelope_of(&payload);
            // square 服务端主动广播（如通知中心 notification.created/revoked）把真实
            // event_type 放在帧顶层、payload 为裸负载；客户端 publish 帧顶层固定为
            // "custom"（envelope 在 payload 内）。顶层非 "custom" 时优先采信，
            // 其余沿用 envelope 解析，群聊等既有消费行为不变。
            let event_type = match value.get("event_type").and_then(Value::as_str) {
                Some(explicit) if explicit != "custom" => explicit.to_string(),
                _ => event_type,
            };
            let _ = events_tx.send(BusEvent {
                topic: topic.to_string(),
                event_type,
                publisher_id: value
                    .get("publisher_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                timestamp: value
                    .get("timestamp")
                    .and_then(Value::as_i64)
                    .unwrap_or_default(),
                payload: inner,
            });
        }
    }
}

/// 从 square 帧 `payload` 中提取 envelope `(event_type, inner_payload)`。
/// 兼容两种形态：信封 `{event_type, payload: {...}}` 与裸 payload。
pub(crate) fn envelope_of(payload: &Value) -> (String, Value) {
    let event_type = payload
        .get("event_type")
        .and_then(Value::as_str)
        .unwrap_or("custom")
        .to_string();
    match payload.get("payload") {
        Some(inner) if inner.is_object() => (event_type, inner.clone()),
        _ => (event_type, payload.clone()),
    }
}

#[cfg(test)]
#[path = "square_bus_tests.rs"]
mod tests;
