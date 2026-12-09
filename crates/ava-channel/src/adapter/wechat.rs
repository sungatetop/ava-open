//! 微信适配器：基于 ilinkai HTTP 长轮询（`ilink/bot/getupdates`）。
//!
//! 协议要点：
//! - 认证：`Authorization: Bearer <token>`，token 形如 `xxx@im.bot:yyy`（配置下发）；
//! - 入站：轮询 `get_updates_buf` 游标，解析 `msgs[].item_list` 的 text/image/voice/file/video；
//! - 出站：`ilink/bot/sendmessage`，携带 `context_token`（每次入站缓存）；
//! - typing：先 `ilink/bot/getconfig` 取 typing_ticket，再 `ilink/bot/sendtyping`。
//!
//! 微信仅支持单聊；群聊/群成员等能力返回 `Unsupported`。

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Mutex;
use uuid::Uuid;

use super::{
    truncate_utf8, ChannelAdapter, ChannelCapabilities, ChannelError, SharedChannelEventTx,
    WechatConfig,
};
use crate::model::ChannelKind;

use super::wechat_cdn::{
    download_wechat_media, expected_md5, known_size_over_limit, MediaDownloadError,
};

const ITEM_TEXT: u32 = 1;
const ITEM_IMAGE: u32 = 2;
const ITEM_VOICE: u32 = 3;
const ITEM_FILE: u32 = 4;
const ITEM_VIDEO: u32 = 5;
const MESSAGE_TYPE_BOT: u32 = 2;
const MESSAGE_STATE_GENERATING: u32 = 1;
const MESSAGE_STATE_FINISH: u32 = 2;
const TYPING_STATUS_TYPING: u32 = 1;
const ILINK_APP_ID: &str = "bot";
const WEIXIN_CHANNEL_VERSION: &str = "2.1.1";
const ERRCODE_SESSION_EXPIRED: i64 = -14;
const SESSION_PAUSE_DURATION_SECS: u64 = 60 * 60;
const DEFAULT_BASE_URL: &str = "https://ilinkai.weixin.qq.com";
/// 微信流式形态（真机冒烟 2026-10-02 实测定型）：客户端把每条 `sendmessage`
/// 渲染为**独立气泡**（无原地更新），且服务端按 `client_id` 去重——FINISH
/// 复用 GENERATING 的 id 定稿会被吞。故流式体验由「首条 GENERATING(1) 预览
/// 加 typing 指示、新 `client_id` 的 FINISH(2) 完整定稿」构成，不做渐进刷屏。
/// 流式累计文本字节上限（低于能力上限 4000，为状态膨胀留余量）。
const STREAM_TEXT_MAX_BYTES: usize = 3_000;

/// 单目标进行中的流式消息：首条增量以 GENERATING(1) 预览（稳定 `client_id`），
/// 后续增量仅累计，定稿由 [`WechatAdapter::stream_finish`] 以新 `client_id`
/// 发送 FINISH(2)（保证送达）。
///
/// 协议依据：iLink `message_state` 0=NEW / 1=GENERATING / 2=FINISH（发送路径恒为 FINISH）。
struct StreamState {
    client_id: String,
    text: String,
    started: bool,
}

fn build_client_version(version: &str) -> u32 {
    let mut out = 0u32;
    for (i, part) in version.split('.').enumerate() {
        let shift = 8 * (3 - i);
        out |= (part.parse::<u32>().unwrap_or(0) & 0xFF) << shift;
    }
    out
}

/// ilink 协议要求每个 POST 请求体携带 `base_info.channel_version`。
/// 服务端依赖该字段做消息路由，缺失会导致 getupdates/sendmessage 静默丢弃消息。
fn build_base_info() -> Value {
    json!({ "channel_version": WEIXIN_CHANNEL_VERSION })
}

fn random_wechat_uin() -> String {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use rand::RngCore;
    let mut bytes = [0u8; 4];
    rand::thread_rng().fill_bytes(&mut bytes);
    let uint32 = u32::from_be_bytes(bytes);
    BASE64.encode(uint32.to_string().as_bytes())
}

/// item 媒体对象：优先 `{kind}_item.media`，兼容顶层 `media`（字段位置两形态）。
fn item_media<'a>(item: &'a Value, kind_field: &str) -> Option<&'a Value> {
    let nested = &item[kind_field]["media"];
    if nested.is_object() {
        return Some(nested);
    }
    let top = &item["media"];
    top.is_object().then_some(top)
}

#[derive(Clone)]
struct WechatState {
    get_updates_buf: String,
    context_tokens: HashMap<String, String>,
    typing_tickets: HashMap<String, (String, Instant)>,
    session_pause_until: Option<Instant>,
    base_url: String,
    is_running: bool,
    /// 扫码登录状态（供前端轮询）：`idle` / `wait` / `scaned_but_redirect` / `confirmed` / `expired`。
    qrcode_status: Value,
    /// 登录成功后的 ilink 用户 ID。
    ilink_user_id: String,
}

/// 微信 ilinkai 机器人适配器。
#[derive(Clone)]
pub struct WechatAdapter {
    token: Arc<Mutex<Option<String>>>,
    http: reqwest::Client,
    state: Arc<Mutex<WechatState>>,
    /// 进行中的流式消息（target → StreamState）。
    streams: Arc<Mutex<HashMap<String, StreamState>>>,
    event_tx: SharedChannelEventTx,
}

impl WechatAdapter {
    pub fn new(config: WechatConfig) -> Self {
        let base_url = config
            .base_url
            .clone()
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
        Self {
            token: Arc::new(Mutex::new(config.token.clone().filter(|t| !t.is_empty()))),
            http: reqwest::Client::new(),
            state: Arc::new(Mutex::new(WechatState {
                get_updates_buf: String::new(),
                context_tokens: HashMap::new(),
                typing_tickets: HashMap::new(),
                session_pause_until: None,
                base_url,
                is_running: false,
                qrcode_status: json!({ "status": "idle" }),
                ilink_user_id: config.ilink_user_id.unwrap_or_default(),
            })),
            streams: Arc::new(Mutex::new(HashMap::new())),
            event_tx: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    async fn api_post(&self, path: &str, body: Value) -> Result<Value, ChannelError> {
        let base_url = self.state.lock().await.base_url.clone();
        let url = format!("{base_url}/{path}");
        let mut req_body = body.clone();
        if req_body.get("base_info").is_none() {
            req_body["base_info"] = build_base_info();
        }
        let mut req = self.http.post(&url).json(&req_body);
        req = req
            .header("X-WECHAT-UIN", random_wechat_uin())
            .header("Content-Type", "application/json")
            .header("AuthorizationType", "ilink_bot_token")
            .header("iLink-App-Id", ILINK_APP_ID)
            .header(
                "iLink-App-ClientVersion",
                build_client_version(WEIXIN_CHANNEL_VERSION).to_string(),
            );
        let token = self.token.lock().await.clone();
        if let Some(token) = token {
            req = req.header("Authorization", format!("Bearer {token}"));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ChannelError::Network(e.to_string()))?;
        let data: Value = resp
            .json()
            .await
            .map_err(|e| ChannelError::Platform(e.to_string()))?;
        Ok(data)
    }

    async fn api_get(&self, path: &str, params: &[(&str, &str)]) -> Result<Value, ChannelError> {
        let base_url = self.state.lock().await.base_url.clone();
        let url = format!("{base_url}/{path}");
        let mut req = self.http.get(&url).query(params);
        req = req
            .header("X-WECHAT-UIN", random_wechat_uin())
            .header("Content-Type", "application/json")
            .header("AuthorizationType", "ilink_bot_token")
            .header("iLink-App-Id", ILINK_APP_ID)
            .header(
                "iLink-App-ClientVersion",
                build_client_version(WEIXIN_CHANNEL_VERSION).to_string(),
            );
        let token = self.token.lock().await.clone();
        if let Some(token) = token {
            req = req.header("Authorization", format!("Bearer {token}"));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ChannelError::Network(e.to_string()))?;
        let data: Value = resp
            .json()
            .await
            .map_err(|e| ChannelError::Platform(e.to_string()))?;
        Ok(data)
    }

    /// 发送底层消息原语：调用方组装 `msg` 载荷（含 client_id / message_state）。
    async fn send_raw_message(&self, weixin_msg: Value) -> Result<String, ChannelError> {
        let data = self.api_post("ilink/bot/sendmessage", json!({ "msg": weixin_msg })).await?;
        let errcode = data["errcode"].as_i64().unwrap_or(0);
        if errcode != 0 {
            let errmsg = data["errmsg"].as_str().unwrap_or("Unknown error");
            let client_id = weixin_msg["client_id"].as_str().unwrap_or("");
            let msg_state = weixin_msg["message_state"].as_u64().unwrap_or(0);
            tracing::warn!(client_id, msg_state, errcode, %errmsg, "wechat sendmessage rejected");
            return Err(ChannelError::Platform(format!(
                "WeChat send error (code {errcode}): {errmsg}"
            )));
        }
        Ok(data["message_id"].as_str().unwrap_or("").to_string())
    }

    fn new_client_id() -> String {
        format!(
            "ava-{}",
            Uuid::new_v4().to_string().chars().take(12).collect::<String>()
        )
    }

    async fn send_message(
        &self,
        to_user_id: &str,
        item_list: Vec<Value>,
        context_token: &str,
    ) -> Result<String, ChannelError> {
        let mut weixin_msg = json!({
            "from_user_id": "",
            "to_user_id": to_user_id,
            "client_id": Self::new_client_id(),
            "message_type": MESSAGE_TYPE_BOT,
            "message_state": MESSAGE_STATE_FINISH,
        });
        if !item_list.is_empty() {
            weixin_msg["item_list"] = json!(item_list);
        }
        if !context_token.is_empty() {
            weixin_msg["context_token"] = json!(context_token);
        }
        self.send_raw_message(weixin_msg).await
    }

    /// 发送流式文本消息（指定 client_id 与 message_state）。
    ///
    /// 流式消息必须携带 context_token（回复路由依据），缺失即报错。
    async fn send_stream_message(
        &self,
        to_user_id: &str,
        client_id: &str,
        text: &str,
        message_state: u32,
    ) -> Result<String, ChannelError> {
        let context_token = {
            let state = self.state.lock().await;
            state
                .context_tokens
                .get(to_user_id)
                .cloned()
                .ok_or_else(|| ChannelError::Platform("No context token for this user".to_string()))?
        };
        let weixin_msg = json!({
            "from_user_id": "",
            "to_user_id": to_user_id,
            "client_id": client_id,
            "message_type": MESSAGE_TYPE_BOT,
            "message_state": message_state,
            "item_list": [{ "type": ITEM_TEXT, "text_item": { "text": text } }],
            "context_token": context_token,
        });
        self.send_raw_message(weixin_msg).await
    }

    /// 累计流式文本并判定是否发送 GENERATING 预览。返回 `Some((client_id, 累计文本))`
    /// 表示应发送（每流仅首条增量触发）；`None` 表示仅累计。
    async fn plan_stream_send(&self, target_id: &str, text: &str) -> Option<(String, String)> {
        let mut streams = self.streams.lock().await;
        let st = streams.entry(target_id.to_string()).or_insert_with(|| StreamState {
            client_id: Self::new_client_id(),
            text: String::new(),
            started: false,
        });
        st.text.push_str(text);
        if st.text.len() > STREAM_TEXT_MAX_BYTES {
            st.text = truncate_utf8(&st.text, STREAM_TEXT_MAX_BYTES);
        }
        // 每流只发首条 GENERATING 预览：客户端无原地更新，后续发送只会新增
        // 气泡刷屏；持续反馈由 typing 指示承担。
        if st.started {
            return None;
        }
        st.started = true;
        Some((st.client_id.clone(), st.text.clone()))
    }

    /// 流式定稿：以 FINISH(2) + **新 client_id** 发送完整文本（真机实测复用
    /// GENERATING 的 id 会被服务端去重丢弃）；无进行中状态时降级为普通发送。
    async fn stream_finish(&self, target_id: &str, text: &str) -> Result<String, ChannelError> {
        let streamed = self.streams.lock().await.remove(target_id);
        match streamed {
            Some(st) => {
                let final_text = truncate_utf8(text, STREAM_TEXT_MAX_BYTES);
                if final_text.is_empty() {
                    return Ok(st.client_id);
                }
                self.send_stream_message(
                    target_id,
                    &Self::new_client_id(),
                    &final_text,
                    MESSAGE_STATE_FINISH,
                )
                .await
            }
            None => self.send_text(target_id, text).await,
        }
    }

    async fn send_text_message(
        &self,
        to_user_id: &str,
        text: &str,
        context_token: &str,
    ) -> Result<String, ChannelError> {
        let item_list = vec![json!({
            "type": ITEM_TEXT,
            "text_item": { "text": text }
        })];
        self.send_message(to_user_id, item_list, context_token).await
    }

    async fn get_typing_ticket(&self, user_id: &str, context_token: &str) -> Result<String, ChannelError> {
        let now = Instant::now();
        {
            let state = self.state.lock().await;
            if let Some((ticket, next_fetch_at)) = state.typing_tickets.get(user_id) {
                if now < *next_fetch_at {
                    return Ok(ticket.clone());
                }
            }
        }
        let body = json!({
            "ilink_user_id": user_id,
            "context_token": if context_token.is_empty() { Value::Null } else { json!(context_token) },
        });
        let data = self.api_post("ilink/bot/getconfig", body).await?;
        if data["ret"].as_i64().unwrap_or(0) == 0 {
            let ticket = data["typing_ticket"].as_str().unwrap_or("").to_string();
            if !ticket.is_empty() {
                let mut state = self.state.lock().await;
                state
                    .typing_tickets
                    .insert(user_id.to_string(), (ticket.clone(), now + Duration::from_secs(24 * 60 * 60)));
                return Ok(ticket);
            }
        }
        Err(ChannelError::Platform("Failed to get typing ticket".to_string()))
    }

    async fn send_typing(&self, user_id: &str, ticket: &str) -> Result<(), ChannelError> {
        let body = json!({
            "ilink_user_id": user_id,
            "typing_ticket": ticket,
            "status": TYPING_STATUS_TYPING,
        });
        self.api_post("ilink/bot/sendtyping", body).await?;
        Ok(())
    }

    /// 开始/延续 typing 状态（ReplyStrategy 使用）。
    pub async fn start_typing(&self, user_id: &str) -> Result<(), ChannelError> {
        let context_token = {
            let state = self.state.lock().await;
            state.context_tokens.get(user_id).cloned().unwrap_or_default()
        };
        if let Ok(ticket) = self.get_typing_ticket(user_id, &context_token).await {
            if !ticket.is_empty() {
                self.send_typing(user_id, &ticket).await?;
            }
        }
        Ok(())
    }

    // --- 扫码登录（ilink 个人微信机器人） ---

    /// 请求二维码：返回 `(qrcode_id, scan_url)`。
    /// `scan_url` 形如 `https://liteapp.weixin.qq.com/q/...`，供前端渲染二维码。
    pub async fn get_qr_code(&self) -> Result<(String, String), ChannelError> {
        let data = self
            .api_get("ilink/bot/get_bot_qrcode", &[("bot_type", "3")])
            .await?;
        let qrcode_id = data["qrcode"]
            .as_str()
            .ok_or_else(|| ChannelError::Platform("Failed to get QR code from API".to_string()))?
            .to_string();
        let scan_url = data["qrcode_img_content"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&qrcode_id)
            .to_string();
        {
            let mut state = self.state.lock().await;
            state.qrcode_status = json!({
                "status": "wait",
                "qrcode": qrcode_id,
                "scan_url": scan_url,
            });
        }
        Ok((qrcode_id, scan_url))
    }

    /// 后台轮询二维码状态直至确认/过期（最多刷新 3 次）。
    /// 成功后写回 token / base_url / ilink_user_id，并更新 `qrcode_status`。
    pub async fn qr_login(&self, qrcode_id: String, scan_url: String) -> Result<String, ChannelError> {
        let mut refresh_count = 0;
        let max_refresh = 3;
        let mut current_qrcode_id = qrcode_id;
        let mut current_base_url = self.state.lock().await.base_url.clone();
        {
            let mut state = self.state.lock().await;
            state.qrcode_status = json!({
                "status": "wait",
                "qrcode": current_qrcode_id,
                "scan_url": scan_url,
            });
        }
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let url = format!(
                "{current_base_url}/ilink/bot/get_qrcode_status?qrcode={current_qrcode_id}"
            );
            let status_data: Value = match self.http.get(&url).send().await {
                Ok(resp) => match resp.json().await {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(%e, "wechat qr status parse failed");
                        continue;
                    }
                },
                Err(e) => {
                    tracing::warn!(%e, "wechat qr status poll failed");
                    continue;
                }
            };
            let status = status_data["status"].as_str().unwrap_or("").to_string();
            {
                let mut state = self.state.lock().await;
                state.qrcode_status = status_data.clone();
            }
            match status.as_str() {
                "confirmed" => {
                    let token = status_data["bot_token"]
                        .as_str()
                        .ok_or_else(|| {
                            ChannelError::Auth("登录已确认但未获取到 bot_token".to_string())
                        })?
                        .to_string();
                    {
                        let mut token_lock = self.token.lock().await;
                        *token_lock = Some(token.clone());
                    }
                    {
                        let mut state = self.state.lock().await;
                        if let Some(base_url) = status_data["baseurl"].as_str() {
                            state.base_url = base_url.to_string();
                        }
                        if let Some(user_id) = status_data["ilink_user_id"].as_str() {
                            state.ilink_user_id = user_id.to_string();
                        }
                    }
                    tracing::info!("wechat qr login success");
                    return Ok(token);
                }
                "expired" => {
                    refresh_count += 1;
                    if refresh_count > max_refresh {
                        return Err(ChannelError::Auth("QR code expired too many times".to_string()));
                    }
                    let (new_id, new_url) = self.get_qr_code().await?;
                    current_qrcode_id = new_id;
                    {
                        let mut state = self.state.lock().await;
                        state.qrcode_status = json!({
                            "status": "wait",
                            "qrcode": current_qrcode_id,
                            "scan_url": new_url,
                        });
                    }
                }
                "scaned_but_redirect" => {
                    if let Some(host) = status_data["redirect_host"].as_str() {
                        if !host.is_empty() {
                            current_base_url = format!("https://{host}");
                        }
                    }
                }
                "wait" => {}
                other => tracing::debug!(status = other, "wechat qr unknown status"),
            }
        }
    }

    /// 当前扫码登录状态（供前端轮询）。
    pub async fn get_qrcode_status(&self) -> Value {
        self.state.lock().await.qrcode_status.clone()
    }

    /// 登录会话信息（base_url / ilink_user_id），供上层持久化到 channels.json。
    pub async fn login_info(&self) -> (Option<String>, Option<String>) {
        let state = self.state.lock().await;
        let ilink_user_id = if state.ilink_user_id.is_empty() {
            None
        } else {
            Some(state.ilink_user_id.clone())
        };
        (Some(state.base_url.clone()), ilink_user_id)
    }

    /// 是否已有有效 token。
    pub async fn has_token(&self) -> bool {
        self.token.lock().await.is_some()
    }

    /// 写入 token（扫码登录成功后由上层持久化并注入）。
    pub async fn set_token(&self, token: String) {
        let mut lock = self.token.lock().await;
        *lock = Some(token);
    }

    async fn poll_once(&self) -> Result<(), ChannelError> {
        {
            let state = self.state.lock().await;
            if let Some(pause_until) = state.session_pause_until {
                if Instant::now() < pause_until {
                    return Ok(());
                }
            }
        }
        let body = {
            let state = self.state.lock().await;
            json!({ "get_updates_buf": state.get_updates_buf })
        };
        tracing::debug!("wechat poll roundtrip start");
        let data = match self.api_post("ilink/bot/getupdates", body).await {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!(%e, "wechat getupdates call failed");
                return Err(e);
            }
        };
        let ret = data["ret"].as_i64().unwrap_or(0);
        let errcode = data["errcode"].as_i64().unwrap_or(0);
        tracing::info!(
            ret,
            errcode,
            msgs = data["msgs"].as_array().map(std::vec::Vec::len).unwrap_or(0),
            errmsg = data["errmsg"].as_str().unwrap_or(""),
            "wechat getupdates roundtrip"
        );
        if ret != 0 || errcode != 0 {
            if errcode == ERRCODE_SESSION_EXPIRED || ret == ERRCODE_SESSION_EXPIRED {
                let mut state = self.state.lock().await;
                state.session_pause_until = Some(Instant::now() + Duration::from_secs(SESSION_PAUSE_DURATION_SECS));
                return Ok(());
            }
            return Err(ChannelError::Platform(format!(
                "getUpdates failed: ret={}, errcode={}, errmsg={}",
                ret,
                errcode,
                data["errmsg"].as_str().unwrap_or("")
            )));
        }
        if let Some(new_buf) = data["get_updates_buf"].as_str() {
            if !new_buf.is_empty() {
                let mut state = self.state.lock().await;
                state.get_updates_buf = new_buf.to_string();
            }
        }
        if let Some(msgs) = data["msgs"].as_array() {
            if !msgs.is_empty() {
                tracing::info!(count = msgs.len(), "wechat poll received messages");
            }
            for msg in msgs {
                tracing::info!(
                    message_type = msg["message_type"].as_u64().unwrap_or(0),
                    from_user_id = msg["from_user_id"].as_str().unwrap_or(""),
                    "wechat poll raw message"
                );
                if let Err(e) = self.process_single_message(msg).await {
                    tracing::warn!(%e, "wechat process message failed");
                }
            }
        }
        Ok(())
    }

    async fn process_single_message(&self, msg: &Value) -> Result<(), ChannelError> {
        if msg["message_type"].as_u64().unwrap_or(0) == MESSAGE_TYPE_BOT as u64 {
            return Ok(());
        }
        let from_user_id = msg["from_user_id"].as_str().unwrap_or("").to_string();
        if from_user_id.is_empty() {
            return Ok(());
        }
        let context_token = msg["context_token"].as_str().unwrap_or("").to_string();
        if !context_token.is_empty() {
            let mut state = self.state.lock().await;
            state
                .context_tokens
                .insert(from_user_id.clone(), context_token.clone());
        }
        let message_id = msg["message_id"]
            .as_str()
            .or(msg["seq"].as_str())
            .unwrap_or("")
            .to_string();
        // 微信 API 部分响应不含 message_id/seq：
        // 空时用 context_token 哈希生成，仍空则随机 UUID。
        let message_id = if message_id.is_empty() {
            let context_token = msg["context_token"].as_str().unwrap_or("");
            if !context_token.is_empty() {
                use std::collections::hash_map::DefaultHasher;
                use std::hash::{Hash, Hasher};
                let mut hasher = DefaultHasher::new();
                context_token.hash(&mut hasher);
                format!("msg_{:x}", hasher.finish())
            } else {
                format!("gen_{}", Uuid::new_v4())
            }
        } else {
            message_id
        };

        let mut content_parts = Vec::new();
        let mut attachments: Vec<Value> = Vec::new();
        let item_list = msg["item_list"].as_array().cloned().unwrap_or_default();
        for item in &item_list {
            match item["type"].as_u64().unwrap_or(0) as u32 {
                ITEM_TEXT => {
                    if let Some(text) = item["text_item"]["text"].as_str() {
                        content_parts.push(text.to_string());
                    }
                }
                ITEM_IMAGE => {
                    // 媒体本体经 ava_attachments 独立成条（无固定占位文本）。
                    match self.try_download_media(item, "image_item", "image", None).await {
                        Ok(att) => attachments.push(att),
                        Err(MediaDownloadError::TooLarge) => {
                            content_parts.push("[图片过大未下载]".to_string());
                        }
                        Err(MediaDownloadError::Failed) => {
                            content_parts.push("[图片下载失败]".to_string());
                        }
                    }
                }
                ITEM_VOICE => {
                    let voice_text = item["voice_item"]["text"].as_str().unwrap_or("");
                    // 语音不下载音频，服务端预转写即正文（有则用实际文本）。
                    content_parts.push(if voice_text.is_empty() {
                        "[voice]".to_string()
                    } else {
                        voice_text.to_string()
                    });
                }
                ITEM_FILE => {
                    let file_name = item["file_item"]["file_name"].as_str().unwrap_or("unknown");
                    if known_size_over_limit(item, "file_item") {
                        content_parts.push(format!("[{file_name}（过大未下载）]"));
                    } else {
                        match self
                            .try_download_media(item, "file_item", "file", Some(file_name))
                            .await
                        {
                            Ok(att) => attachments.push(att),
                            Err(_) => content_parts.push("[文件下载失败]".to_string()),
                        }
                    }
                }
                ITEM_VIDEO => {
                    match self
                        .try_download_media(item, "video_item", "video", None)
                        .await
                    {
                        Ok(att) => attachments.push(att),
                        Err(_) => content_parts.push("[视频下载失败]".to_string()),
                    }
                }
                _ => {}
            }
        }
        let content = content_parts.join("\n");
        // 纯媒体消息无文本正文，凭附件放行（说明文案由 server 层生成）。
        if content.is_empty() && attachments.is_empty() {
            return Ok(());
        }
        let _ = self.start_typing(&from_user_id).await;

        let mut event_payload = json!({
            "platform": "wechat",
            "from_user_id": from_user_id,
            "content": content,
            "context_token": context_token,
            "message_id": message_id,
            "item_list": msg["item_list"].clone(),
        });
        // 适配器侧下载的媒体 → 附件（与飞书/钉钉共用注入约定）。
        if !attachments.is_empty() {
            event_payload["ava_attachments"] = json!(attachments);
        }
        if let Ok(tx_lock) = self.event_tx.lock() {
            if let Some(tx) = tx_lock.as_ref() {
                let send_ok = tx.send((ChannelKind::new(ChannelKind::WECHAT), event_payload)).is_ok();
                tracing::info!(send_ok, "wechat event sent to manager");
            } else {
                tracing::warn!("wechat event_tx not injected, dropping event");
            }
        } else {
            tracing::warn!("wechat event_tx lock poisoned");
        }
        Ok(())
    }

    /// 尝试下载一条媒体 item（解析 `media` → CDN 下载 → 解密落盘），
    /// 成功返回注入 payload `ava_attachments` 的附件 JSON；
    /// 无媒体对象 / 下载失败返回 `Err`，由调用方按类别降级占位文本。
    async fn try_download_media(
        &self,
        item: &Value,
        kind_field: &str,
        kind: &str,
        file_name: Option<&str>,
    ) -> Result<Value, MediaDownloadError> {
        let media = item_media(item, kind_field).ok_or(MediaDownloadError::Failed)?;
        let (path, mime) =
            download_wechat_media(&self.http, media, kind, file_name, expected_md5(item, kind_field))
                .await?;
        Ok(json!({
            "kind": kind,
            "path": path.to_string_lossy(),
            "mime": mime,
            "name": file_name,
        }))
    }
}

impl ChannelAdapter for WechatAdapter {
    fn channel(&self) -> ChannelKind {
        ChannelKind::new(ChannelKind::WECHAT)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities::wechat()
    }

    fn start(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move {
            {
                let mut state = self.state.lock().await;
                if state.is_running {
                    return Ok(());
                }
                state.is_running = true;
            }
            let this = self.clone();
            tokio::spawn(async move {
                let mut consecutive_failures = 0u32;
                loop {
                    let running = this.state.lock().await.is_running;
                    if !running {
                        break;
                    }
                    if this.token.lock().await.is_none() {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                    match this.poll_once().await {
                        Ok(()) => {
                            consecutive_failures = 0;
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                        Err(e) => {
                            consecutive_failures += 1;
                            let delay = if consecutive_failures >= 5 { 30 } else { 2 };
                            tokio::time::sleep(Duration::from_secs(delay)).await;
                            tracing::warn!(%e, "wechat poll error");
                        }
                    }
                }
            });
            Ok(())
        })
    }

    fn stop(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move {
            let mut state = self.state.lock().await;
            state.is_running = false;
            Ok(())
        })
    }

    fn test_connection(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move {
            let has_token = self.token.lock().await.is_some();
            if has_token {
                Ok(())
            } else {
                Err(ChannelError::Auth("No valid token, need QR login".to_string()))
            }
        })
    }

    fn send_text<'a>(
        &'a self,
        target_id: &'a str,
        content: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let context_token = {
                let state = self.state.lock().await;
                state
                    .context_tokens
                    .get(target_id)
                    .cloned()
                    .ok_or_else(|| ChannelError::Platform("No context token for this user".to_string()))?
            };
            self.send_text_message(target_id, content, &context_token).await
        })
    }

    fn reply_text<'a>(
        &'a self,
        message_id: &'a str,
        content: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.send_text(message_id, content).await })
    }

    fn send_card<'a>(
        &'a self,
        target_id: &'a str,
        card: Value,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let text = serde_json::to_string(&card).unwrap_or_default();
            self.send_text(target_id, &text).await
        })
    }

    fn update_card<'a>(
        &'a self,
        _message_id: &'a str,
        _card: Value,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { Err(ChannelError::Unsupported) })
    }

    fn send_typing<'a>(
        &'a self,
        target_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.start_typing(target_id).await })
    }

    fn send_delta<'a>(
        &'a self,
        target_id: &'a str,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            match self.plan_stream_send(target_id, text).await {
                Some((client_id, accumulated)) => {
                    self.send_stream_message(
                        target_id,
                        &client_id,
                        &accumulated,
                        MESSAGE_STATE_GENERATING,
                    )
                    .await
                    .map(|_| ())
                }
                None => Ok(()),
            }
        })
    }

    fn send_end<'a>(
        &'a self,
        target_id: &'a str,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.stream_finish(target_id, text).await })
    }

    fn clear_stream_state<'a>(
        &'a self,
        target_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            self.streams.lock().await.remove(target_id);
            Ok(())
        })
    }

    fn set_event_sender(&self, tx: UnboundedSender<(ChannelKind, Value)>) {
        if let Ok(mut lock) = self.event_tx.lock() {
            *lock = Some(tx);
        }
    }
}

#[cfg(test)]
#[path = "wechat_tests.rs"]
mod tests;
