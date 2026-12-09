//! 飞书适配器：基于 Lark WebSocket 长连接（pbbp2 protobuf 二进制帧）。
//!
//! 协议要点（`lark-websocket-protobuf` 已弃用，
//! 改为用 `prost` 自行实现 pbbp2 的 [`PbFrame`] / [`PbHeader`] 编解码）：
//! - 认证：`POST https://open.feishu.cn/open-apis/auth/v3/tenant_access_token/internal`
//!   获取 tenant_access_token（缓存 ~7000s）；
//! - 建连：`POST https://open.feishu.cn/callback/ws/endpoint`（失败回退 open-apis 前缀）
//!   获取 `data.URL`，再 `connect_async`；
//! - 入站：二进制帧 `method==1` 且 header `type==event` → 解析 payload JSON → 写事件通道
//!   并回 `event_ack`；`method==0` 且 `type==ping` → 回 `pong`；
//! - 出站：按 `oc_`/`ou_` 前缀选 `receive_id_type`，发送文本/卡片/文件，支持 reply 与 PATCH 更新。

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use prost::Message;
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Mutex;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::protocol::Message as WsMessage;

use super::feishu_cardkit::{
    build_cardkit_card_json, request_close_settings, request_create_card, request_delete_card,
    request_update_element, request_update_note, CardKitIds,
};
use super::feishu_thinking::{
    compose_card_text, degrade_backend, split_utf8_chunks, thinking_display, tool_status_line,
    StreamState, StreamingBackend,
};
use super::feishu_typing::{
    request_add_reaction, request_remove_reaction, AddDecision, TypingReactionRegistry,
};
use super::{
    build_stream_card, truncate_utf8, ChannelAdapter, ChannelCapabilities, ChannelError,
    FeishuConfig, SharedChannelEventTx, STREAM_CARD_MAX_TEXT,
};
use crate::model::ChannelKind;

const TOKEN_URL: &str = "https://open.feishu.cn/open-apis/auth/v3/tenant_access_token/internal";
const ENDPOINT_URL: &str = "https://open.feishu.cn/callback/ws/endpoint";
const ENDPOINT_URL_ALT: &str = "https://open.feishu.cn/open-apis/callback/ws/endpoint";
const TOKEN_CACHE_SECS: u64 = 7000;
/// WS 建连超时兜底：connect_async 内部（TCP/TLS/升级）无内建超时，
/// 一旦挂起会静默卡死任务（本次排障实证），必须显式限时。
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// 端点请求头（locale 与 User-Agent 注释为
/// "consumed by gateway"，网关据此识别客户端）。
const ENDPOINT_USER_AGENT: &str = "oapi-node-sdk/1.74.0";
/// `ClientConfig.PingInterval` 缺省时的客户端 ping 间隔（秒）。
const DEFAULT_PING_INTERVAL_SECS: u64 = 30;
/// 连续认证失败判定阈值：达到即视为凭证失效（需重新授权）。
const AUTH_FAILURE_THRESHOLD: u32 = 3;
/// 发送者姓名查询：`contact/v3/users/{open_id}`（需要 `contact:user.base:readonly`）。
const CONTACT_USER_URL: &str = "https://open.feishu.cn/open-apis/contact/v3/users";
/// 机器人自身信息查询（返回 `bot.open_id`）：用于「消息是否 @ 了我」的结构化判定。
const BOT_INFO_URL: &str = "https://open.feishu.cn/open-apis/bot/v3/info";
/// 消息内资源下载（图片/表情包）：`im/v1/messages/{id}/resources/{file_key}`。
const RESOURCE_BASE_URL: &str = "https://open.feishu.cn/open-apis/im/v1/messages";
/// 入站媒体单文件大小上限（超限不下载，退化为占位文本）。
const MEDIA_MAX_BYTES: u64 = 20 * 1024 * 1024;
/// 姓名缓存 TTL：姓名低频变化，命中期内零网络开销。
const NAME_CACHE_TTL: Duration = Duration::from_secs(3600);
/// 姓名负缓存 TTL：解析失败（如权限不足/用户不可见）短期内不再重试，避免打爆配额。
const NAME_NEG_CACHE_TTL: Duration = Duration::from_secs(600);
/// 单次姓名查询超时：入站事件处理在 WS 循环内同步 await，必须限时防挂起。
const CONTACT_REQ_TIMEOUT: Duration = Duration::from_secs(3);

/// Lark WS 二进制帧（pbbp2 协议）。字段 tag/wire 类型遵循服务端
/// protobuf schema：service/method 为 varint 整型（tag 3/4），payload 在
/// tag 8（tag 6/7 是 payloadEncoding/payloadType 字符串）——此前误将 service
/// 定义为 string、payload 定义为 tag 6，导致真实服务端帧解码失败、发出的帧
/// 也无法被服务端解析（本次排障实证）。
#[derive(Clone, PartialEq, ::prost::Message)]
pub struct PbFrame {
    #[prost(uint64, tag = "1")]
    pub seq_id: u64,
    #[prost(uint64, tag = "2")]
    pub log_id: u64,
    #[prost(int32, tag = "3")]
    pub service: i32,
    #[prost(int32, tag = "4")]
    pub method: i32,
    #[prost(message, repeated, tag = "5")]
    pub headers: Vec<PbHeader>,
    #[prost(string, tag = "6")]
    pub payload_encoding: String,
    #[prost(string, tag = "7")]
    pub payload_type: String,
    #[prost(bytes = "vec", tag = "8")]
    pub payload: Vec<u8>,
    #[prost(string, tag = "9")]
    pub log_id_new: String,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct PbHeader {
    #[prost(string, tag = "1")]
    pub key: String,
    #[prost(string, tag = "2")]
    pub value: String,
}

/// 发送者姓名缓存共享句柄（open_id → (姓名, 解析时间)；None = 负缓存）。
type SharedNameCache = Arc<Mutex<HashMap<String, (Option<String>, Instant)>>>;

/// 飞书适配器。
#[derive(Clone)]
pub struct FeishuAdapter {
    config: FeishuConfig,
    token: Arc<Mutex<Option<(String, Instant)>>>,
    http: reqwest::Client,
    event_tx: SharedChannelEventTx,
    shutdown_tx: Arc<Mutex<Option<broadcast::Sender<()>>>>,
    stream_cards: Arc<Mutex<HashMap<String, StreamState>>>,
    auth_failures: Arc<AtomicU32>,
    ws_connected: Arc<AtomicBool>,
    /// 发送者姓名缓存（open_id → (姓名, 解析时间)；None = 负缓存）。
    name_cache: SharedNameCache,
    /// 机器人自身 open_id（懒加载，进程内缓存）。
    bot_open_id: Arc<Mutex<Option<String>>>,
    /// typing 表情回应状态机（target_id → 回应状态；本回合熔断/去重）。
    typing_reactions: TypingReactionRegistry,
}

impl FeishuAdapter {
    pub fn new(config: FeishuConfig) -> Self {
        Self {
            config,
            token: Arc::new(Mutex::new(None)),
            http: reqwest::Client::new(),
            event_tx: Arc::new(std::sync::Mutex::new(None)),
            shutdown_tx: Arc::new(Mutex::new(None)),
            stream_cards: Arc::new(Mutex::new(HashMap::new())),
            auth_failures: Arc::new(AtomicU32::new(0)),
            ws_connected: Arc::new(AtomicBool::new(false)),
            name_cache: Arc::new(Mutex::new(HashMap::new())),
            bot_open_id: Arc::new(Mutex::new(None)),
            typing_reactions: TypingReactionRegistry::new(),
        }
    }

    /// 记一次认证失败；达到阈值时告警（连接态由 [`Self::is_auth_failed`] 供上层查询）。
    fn note_auth_failure(&self) {
        let n = self.auth_failures.fetch_add(1, Ordering::Relaxed) + 1;
        if n == AUTH_FAILURE_THRESHOLD {
            tracing::warn!(
                n,
                "feishu auth failures reached threshold, credentials likely invalid"
            );
        }
    }

    /// 凭证是否已失效（连续认证失败达到阈值，需重新授权）。
    pub fn is_auth_failed(&self) -> bool {
        self.auth_failures.load(Ordering::Relaxed) >= AUTH_FAILURE_THRESHOLD
    }

    /// WS 长连接是否已建立（已注册启用但未建连 → 上层呈现「待生效」）。
    pub fn is_ws_connected(&self) -> bool {
        self.ws_connected.load(Ordering::Acquire)
    }

    /// 流式更新统一入口：正文与思考增量共用，按 target 取/建状态，累积
    /// 文本并节流更新（同一节流锚点，保证同窗口不重复更新）。
    ///
    /// 双后端分流（见 [`StreamingBackend`]）：优先 CardKit 实体幂等增量
    /// （PUT elements），任一步失败即降级 message.patch 整卡路径并补发本次
    /// 内容，本回合不再重试 CardKit。首次到达（无状态）不走节流直接建卡：
    /// 建 CardKit 实体 → 发引用消息投递到会话；建实体或引用消息失败则回退
    /// patch 建卡（引用消息失败时额外回收实体，best-effort）。
    async fn stream_card_append(
        &self,
        target_id: &str,
        answer_chunk: Option<&str>,
        thinking_chunk: Option<&str>,
    ) -> Result<(), ChannelError> {
        const STREAM_CARD_THROTTLE: Duration = Duration::from_millis(500);
        enum Action {
            Throttled,
            /// CardKit 实体增量（锁内已产出幂等对；含消息 id 供降级补发）。
            CardKitUpdate {
                message_id: String,
                entity_id: String,
                text: String,
                sequence: u64,
                uuid: String,
            },
            /// 降级 / patch 路径：对消息整卡 PATCH。
            MessagePatch { message_id: String, text: String },
            /// 首包建卡（CardKit 实体优先，失败降级 patch 建卡）。
            Create { thinking: String, answer: String },
        }
        // 先锁状态并决定动作，避免跨 await 持锁。
        let action = {
            let mut cards = self.stream_cards.lock().await;
            match cards.get_mut(target_id) {
                Some(state) => {
                    if let Some(chunk) = answer_chunk {
                        state.answer.push_str(chunk);
                    }
                    if let Some(chunk) = thinking_chunk {
                        state.thinking.push_str(chunk);
                    }
                    if state.last_update.elapsed() < STREAM_CARD_THROTTLE {
                        Action::Throttled
                    } else {
                        state.last_update = Instant::now();
                        let text = state.composed_text();
                        match &state.backend {
                            StreamingBackend::CardKit { card_id } => {
                                let (sequence, uuid) = state.ids.next();
                                Action::CardKitUpdate {
                                    message_id: state.card_id.clone(),
                                    entity_id: card_id.clone(),
                                    text,
                                    sequence,
                                    uuid,
                                }
                            }
                            StreamingBackend::MessagePatch => Action::MessagePatch {
                                message_id: state.card_id.clone(),
                                text,
                            },
                        }
                    }
                }
                None => Action::Create {
                    thinking: thinking_chunk.unwrap_or_default().to_string(),
                    answer: answer_chunk.unwrap_or_default().to_string(),
                },
            }
        };
        match action {
            Action::Throttled => Ok(()),
            Action::CardKitUpdate {
                message_id,
                entity_id,
                text,
                sequence,
                uuid,
            } => {
                // CardKit 任一步失败（含 token 获取）→ 降级 message.patch
                // 并立即以 patch 路径补发本次内容（失败忽略，下个增量续传）。
                let updated = match self.get_token().await {
                    Ok(token) => {
                        request_update_element(
                            &self.http,
                            &token,
                            &entity_id,
                            &text,
                            sequence,
                            &uuid,
                        )
                        .await
                    }
                    Err(e) => Err(e),
                };
                if updated.is_err() {
                    {
                        let mut cards = self.stream_cards.lock().await;
                        if let Some(state) = cards.get_mut(target_id) {
                            if let Some(degraded) = degrade_backend(&state.backend) {
                                state.backend = degraded;
                            }
                        }
                    }
                    let _ = self
                        .update_message(
                            &message_id,
                            "interactive",
                            build_stream_card(&self.channel(), &text),
                        )
                        .await;
                }
                Ok(())
            }
            Action::MessagePatch { message_id, text } => {
                let _ = self
                    .update_message(
                        &message_id,
                        "interactive",
                        build_stream_card(&self.channel(), &text),
                    )
                    .await;
                Ok(())
            }
            Action::Create { thinking, answer } => {
                // 建卡时无工具状态行（ToolStarted 无卡时走独立文本，不建卡）。
                let text = truncate_utf8(
                    &compose_card_text(&thinking_display(&thinking), &answer, /*status_line*/ None),
                    STREAM_CARD_MAX_TEXT,
                );
                let rt = Self::receive_id_type(target_id);
                let token = self.get_token().await?;
                let ids = CardKitIds::default();
                // CardKit 实体优先；建实体失败直接降级，引用消息失败回收实体
                // （best-effort）后降级——两条降级路径均为 patch 建卡。
                // header 标题取自配置（None=不渲染，保持无标题外观）。
                let (backend, message_id) =
                    match request_create_card(
                        &self.http,
                        &token,
                        &build_cardkit_card_json(&text, self.config.card_title.as_deref()),
                    )
                    .await
                    {
                        Ok(entity_id) => {
                            let content =
                                json!({ "type": "card", "data": { "card_id": entity_id } });
                            match self
                                .send_message(rt, target_id, "interactive", content, None)
                                .await
                            {
                                Ok(message_id) => {
                                    (StreamingBackend::CardKit { card_id: entity_id }, message_id)
                                }
                                Err(_) => {
                                    let _ =
                                        request_delete_card(&self.http, &token, &entity_id).await;
                                    let message_id = self
                                        .send_message(
                                            rt,
                                            target_id,
                                            "interactive",
                                            build_stream_card(&self.channel(), &text),
                                            None,
                                        )
                                        .await?;
                                    (StreamingBackend::MessagePatch, message_id)
                                }
                            }
                        }
                        Err(_) => {
                            let message_id = self
                                .send_message(
                                    rt,
                                    target_id,
                                    "interactive",
                                    build_stream_card(&self.channel(), &text),
                                    None,
                                )
                                .await?;
                            (StreamingBackend::MessagePatch, message_id)
                        }
                    };
                let mut cards = self.stream_cards.lock().await;
                cards.insert(
                    target_id.to_string(),
                    StreamState {
                        card_id: message_id,
                        backend,
                        ids,
                        last_update: Instant::now(),
                        started_at: Instant::now(),
                        thinking,
                        answer,
                        status_line: None,
                    },
                );
                Ok(())
            }
        }
    }

    /// 流式结束：卡片只保留完整正文（thinking 仅流式过程展示，不进最终
    /// 态）；正文超出卡片限额时首块写入卡片、溢出按行分块作为后续文本
    /// 消息直发，保证最终回复完整送达（溢出分块）。
    ///
    /// CardKit 路径：PUT 正文首块 → settings 关流式（写 ≤50 字符摘要）→
    /// note 写耗时页脚（best-effort，失败仅 warn，不影响 finish 结果）；
    /// 任一步失败落 patch finish 路径（实体仍被引用消息持有，不 DELETE）。
    /// patch 路径：整卡 PATCH 首块，更新失败回退分块直发正文全文。
    async fn stream_card_finish(&self, target_id: &str, text: &str) -> Result<String, ChannelError> {
        let state = {
            let mut cards = self.stream_cards.lock().await;
            cards.remove(target_id)
        };
        let Some(StreamState {
            card_id,
            backend,
            mut ids,
            started_at,
            thinking,
            ..
        }) = state
        else {
            return self.send_text_chunks(target_id, text).await;
        };
        // 正文按卡片限额分块：首块进卡片，溢出直发（thinking 不进最终态）。
        let mut chunks = split_utf8_chunks(text, STREAM_CARD_MAX_TEXT).into_iter();
        let first = chunks.next().unwrap_or_default();
        let rest: Vec<String> = chunks.collect();
        match backend {
            StreamingBackend::MessagePatch => {
                if text.is_empty() {
                    // 仅思考无正文：保留卡片原样（思考 blockquote 继续展示）。
                    return Ok(card_id);
                }
                let card = build_stream_card(&self.channel(), &first);
                match self.update_message(&card_id, "interactive", card).await {
                    Ok(()) => {
                        self.send_text_rest(target_id, &rest).await;
                        Ok(card_id)
                    }
                    // 更新失败（如卡片不可更新）：回退为分块直发正文全文。
                    Err(_) => {
                        self.send_text_chunks(target_id, text).await?;
                        Ok(card_id)
                    }
                }
            }
            StreamingBackend::CardKit { card_id: entity_id } => {
                // 摘要来源：最终正文优先，其次思考累积；两者皆空跳过关流式
                // （保留 `[Generating...]`，对齐 patch 路径早退）。
                if text.is_empty() && thinking.is_empty() {
                    return Ok(card_id);
                }
                let summary = if text.is_empty() { thinking.as_str() } else { text };
                // 收尾序列：正文 PUT（有最终文本时）→ settings 关流式写摘要。
                let mut cardkit_ok = true;
                if !text.is_empty() {
                    let (sequence, uuid) = ids.next();
                    cardkit_ok = match self.get_token().await {
                        Ok(token) => {
                            request_update_element(
                                &self.http,
                                &token,
                                &entity_id,
                                &first,
                                sequence,
                                &uuid,
                            )
                            .await
                            .is_ok()
                        }
                        Err(_) => false,
                    };
                }
                if cardkit_ok {
                    let (sequence, uuid) = ids.next();
                    cardkit_ok = match self.get_token().await {
                        Ok(token) => {
                            request_close_settings(
                                &self.http,
                                &token,
                                &entity_id,
                                summary,
                                sequence,
                                &uuid,
                            )
                            .await
                            .is_ok()
                        }
                        Err(_) => false,
                    };
                }
                if cardkit_ok {
                    self.send_text_rest(target_id, &rest).await;
                    // note 耗时页脚：best-effort，任何失败仅 warn，不影响 finish 结果。
                    let note = format!("⏱ {}s", started_at.elapsed().as_secs());
                    match self.get_token().await {
                        Ok(token) => {
                            if let Err(e) =
                                request_update_note(&self.http, &token, &entity_id, &note).await
                            {
                                tracing::warn!(%e, %target_id, "feishu: update cardkit note failed");
                            }
                        }
                        Err(e) => {
                            tracing::warn!(%e, %target_id, "feishu: update cardkit note failed");
                        }
                    }
                    return Ok(card_id);
                }
                // 降级 patch finish 路径；无最终正文保留卡片原样。
                if text.is_empty() {
                    return Ok(card_id);
                }
                let card = build_stream_card(&self.channel(), &first);
                match self.update_message(&card_id, "interactive", card).await {
                    Ok(()) => {
                        self.send_text_rest(target_id, &rest).await;
                        Ok(card_id)
                    }
                    Err(_) => {
                        self.send_text_chunks(target_id, text).await?;
                        Ok(card_id)
                    }
                }
            }
        }
    }

    /// 溢出正文分块直发（best-effort：失败仅记日志，主内容已在卡片）。
    async fn send_text_rest(&self, target_id: &str, rest: &[String]) {
        for chunk in rest {
            if let Err(e) = self.send_text(target_id, chunk).await {
                tracing::debug!(%e, %target_id, "feishu: finish overflow chunk send failed");
            }
        }
    }

    /// 分块直发文本（每块 ≤ [`STREAM_CARD_MAX_TEXT`]，行边界切分）。
    async fn send_text_chunks(&self, target_id: &str, text: &str) -> Result<String, ChannelError> {
        if text.is_empty() {
            return Ok(String::new());
        }
        let mut last = String::new();
        for chunk in split_utf8_chunks(text, STREAM_CARD_MAX_TEXT) {
            last = self.send_text(target_id, &chunk).await?;
        }
        Ok(last)
    }

    /// 工具状态行并入流式卡片（强制刷新点，绕过节流）；目标无卡片返回
    /// `false`，交由分发器维持独立文本反馈。刷新失败仅 debug 日志——组合
    /// 文本每次全量重建，下一正文增量自然携带最新状态行自愈，不降级。
    async fn send_tool_status_inner(
        &self,
        target_id: &str,
        tool_name: &str,
        args: Option<&str>,
    ) -> bool {
        enum Flush {
            /// CardKit 实体增量。
            CardKit {
                entity_id: String,
                text: String,
                sequence: u64,
                uuid: String,
            },
            /// 降级 / patch 路径：对消息整卡 PATCH。
            Patch { message_id: String, text: String },
        }
        // 锁内决策（设状态行 + 强制刷新锚点），锁外发送，避免跨 await 持锁。
        let flush = {
            let mut cards = self.stream_cards.lock().await;
            let Some(state) = cards.get_mut(target_id) else {
                return false;
            };
            state.status_line = Some(tool_status_line(tool_name, args));
            state.last_update = Instant::now();
            let text = state.composed_text();
            match &state.backend {
                StreamingBackend::CardKit { card_id } => {
                    let (sequence, uuid) = state.ids.next();
                    Flush::CardKit {
                        entity_id: card_id.clone(),
                        text,
                        sequence,
                        uuid,
                    }
                }
                StreamingBackend::MessagePatch => Flush::Patch {
                    message_id: state.card_id.clone(),
                    text,
                },
            }
        };
        match flush {
            Flush::CardKit {
                entity_id,
                text,
                sequence,
                uuid,
            } => {
                if let Ok(token) = self.get_token().await {
                    if let Err(e) = request_update_element(
                        &self.http, &token, &entity_id, &text, sequence, &uuid,
                    )
                    .await
                    {
                        tracing::debug!(%e, %target_id, "feishu: tool status cardkit flush failed");
                    }
                }
            }
            Flush::Patch { message_id, text } => {
                if let Err(e) = self
                    .update_message(
                        &message_id,
                        "interactive",
                        build_stream_card(&self.channel(), &text),
                    )
                    .await
                {
                    tracing::debug!(%e, %target_id, "feishu: tool status patch flush failed");
                }
            }
        }
        true
    }

    /// 在入站消息上挂 `Typing` 表情回应（最佳努力；状态机见 [`TypingReactionRegistry`]）。
    ///
    /// 防御：同目标已有状态（重复 add / 已熔断）直接跳过；任何失败
    /// （含 token 获取）即熔断本回合，clear（remove）时复位。
    async fn add_typing_reaction_inner(
        &self,
        target_id: &str,
        message_id: &str,
    ) -> Result<(), ChannelError> {
        if matches!(
            self.typing_reactions.begin_add(target_id, message_id),
            AddDecision::Skip
        ) {
            return Ok(());
        }
        let outcome = async {
            let token = self.get_token().await?;
            request_add_reaction(&self.http, &token, message_id).await
        }
        .await;
        match outcome {
            Ok(reaction_id) => {
                self.typing_reactions.complete_add(target_id, &reaction_id);
                Ok(())
            }
            Err(e) => {
                self.typing_reactions.mark_disabled(target_id);
                Err(e)
            }
        }
    }

    /// 移除 `Typing` 表情回应（幂等）：无状态或从未成功添加（reaction_id 为空）
    /// 时静默成功；状态先行清除，删除失败不回滚（下回合重新 add）。
    async fn remove_typing_reaction_inner(&self, target_id: &str) -> Result<(), ChannelError> {
        let Some(state) = self.typing_reactions.take(target_id) else {
            return Ok(());
        };
        if state.reaction_id.is_empty() {
            return Ok(());
        }
        let token = self.get_token().await?;
        request_remove_reaction(&self.http, &token, &state.message_id, &state.reaction_id).await
    }

    async fn get_token(&self) -> Result<String, ChannelError> {
        // 先查缓存；命中则直接返回，避免跨 await 持锁。
        {
            let token_lock = self.token.lock().await;
            if let Some((token, expiry)) = &*token_lock {
                if !token.trim().is_empty() && expiry.elapsed() < Duration::from_secs(TOKEN_CACHE_SECS) {
                    return Ok(token.clone());
                }
            }
        }
        let body = json!({
            "app_id": self.config.app_id,
            "app_secret": self.config.app_secret.as_deref().unwrap_or(""),
        });
        let resp = self
            .http
            .post(TOKEN_URL)
            .json(&body)
            .send()
            .await
            .map_err(|e| ChannelError::Network(e.to_string()))?
            .json::<Value>()
            .await
            .map_err(|e| ChannelError::Platform(e.to_string()))?;
        if resp["code"] != 0 {
            self.note_auth_failure();
            return Err(ChannelError::Auth(format!(
                "get token failed: {} (code={})",
                resp["msg"].as_str().unwrap_or("unknown"),
                resp["code"]
            )));
        }
        let token = resp["tenant_access_token"]
            .as_str()
            .ok_or_else(|| {
                self.note_auth_failure();
                ChannelError::Auth("缺少 tenant_access_token 凭据".to_string())
            })?
            .to_string();
        // 网络调用完成后重新加锁写入缓存。
        *self.token.lock().await = Some((token.clone(), Instant::now()));
        self.auth_failures.store(0, Ordering::Relaxed);
        Ok(token)
    }

    /// 获取 tenant_access_token（7000s 缓存，建连与 emit 阶段媒体/联系人 API 共用）。
    ///
    /// WS 建连时捕获的 token 会跨 2h TTL 过期；emit 阶段若沿用旧 token，
    /// 资源下载/联系人解析会拿到 400（invalid token）。此处按缓存实时取新。
    async fn obtain_access_token(
        http: &reqwest::Client,
        app_id: &str,
        app_secret: &str,
        token: &Arc<Mutex<Option<(String, Instant)>>>,
    ) -> Option<String> {
        {
            let lock = token.lock().await;
            if let Some((t, e)) = lock.as_ref() {
                if !t.trim().is_empty() && e.elapsed() < Duration::from_secs(TOKEN_CACHE_SECS) {
                    return Some(t.clone());
                }
            }
        }
        let body = json!({ "app_id": app_id, "app_secret": app_secret });
        let resp = http.post(TOKEN_URL).json(&body).send().await.ok()?;
        let value: Value = resp.json().await.ok()?;
        if value["code"] != 0 {
            tracing::debug!(
                code = value["code"].as_i64().unwrap_or(-1),
                "feishu token refresh failed"
            );
            return None;
        }
        let t = value["tenant_access_token"].as_str()?.to_string();
        *token.lock().await = Some((t.clone(), Instant::now()));
        Some(t)
    }
    /// 解析发送者姓名（contact API）：1h 正缓存 / 10min 负缓存；权限缺失
    /// （code=0 但无 name 字段）同样负缓存，避免每条消息重复打 API。
    async fn resolve_user_name(
        http: &reqwest::Client,
        access_token: &str,
        name_cache: &SharedNameCache,
        open_id: &str,
    ) -> Option<String> {
        if let Some((cached, at)) = name_cache.lock().await.get(open_id) {
            let ttl = if cached.is_some() { NAME_CACHE_TTL } else { NAME_NEG_CACHE_TTL };
            if at.elapsed() < ttl {
                return cached.clone();
            }
        }
        let url = format!("https://open.feishu.cn/open-apis/contact/v3/users/{open_id}");
        let resp = http
            .get(url)
            .query(&[("user_id_type", "open_id")])
            .header("Authorization", format!("Bearer {access_token}"))
            .timeout(CONTACT_REQ_TIMEOUT)
            .send()
            .await
            .ok()?;
        let body: Value = resp.json().await.ok()?;
        let name = if body["code"] == 0 {
            body["data"]["user"]["name"].as_str().map(str::to_string)
        } else {
            None
        };
        name_cache
            .lock()
            .await
            .insert(open_id.to_string(), (name.clone(), Instant::now()));
        name
    }

    /// 获取机器人自身 open_id（bot/v3/info，懒加载 + 进程内缓存）。
    async fn fetch_bot_open_id(
        http: &reqwest::Client,
        access_token: &str,
        bot_open_id: &Arc<Mutex<Option<String>>>,
    ) -> Option<String> {
        if let Some(id) = bot_open_id.lock().await.clone() {
            return Some(id);
        }
        let resp = http
            .get(BOT_INFO_URL)
            .header("Authorization", format!("Bearer {access_token}"))
            .send()
            .await
            .ok()?;
        let body: Value = resp.json().await.ok()?;
        let id = body["bot"]["open_id"].as_str()?.to_string();
        *bot_open_id.lock().await = Some(id.clone());
        Some(id)
    }

    /// Collect embedded image image_keys from rich text (post). Payload shapes are compatible
    /// with received-event direct {title, content} and nested post.<locale>.content (first
    /// payload with a content array wins); keys deduped, original order kept.
    fn collect_post_image_keys(content: &Value) -> Vec<String> {
        let mut keys = Vec::new();
        for cand in [content, &content["post"]] {
            let payloads: Vec<&Value> = if cand["content"].is_array() {
                vec![cand]
            } else {
                cand.as_object()
                    .map(|m| m.values().collect())
                    .unwrap_or_default()
            };
            for p in payloads {
                let Some(sections) = p["content"].as_array() else {
                    continue;
                };
                for section in sections {
                    for node in section.as_array().into_iter().flatten() {
                        if node["tag"].as_str() == Some("img") {
                            if let Some(key) = node["image_key"].as_str() {
                                if !keys.iter().any(|k| k == key) {
                                    keys.push(key.to_string());
                                }
                            }
                        }
                    }
                }
                break;
            }
            if !keys.is_empty() {
                break;
            }
        }
        keys
    }

    /// 下载消息内资源文件到本地临时目录（幂等：已存在直接复用）。
    ///
    /// 媒体下载走资源端点 `messages/{id}/resources/{file_key}`：
    /// `resource_type` 为飞书 API 的 `type` 查询参数（image/file/audio/video）。
    /// 图片按魔数嗅探 MIME；音/视频按类别给默认 MIME（飞书语音为 opus、
    /// 视频为 mp4），文件按文件名扩展名细化。失败返回 None（消息退化为
    /// 占位文本，不阻塞入站流程）。
    async fn download_message_resource(
        http: &reqwest::Client,
        access_token: &str,
        message_id: &str,
        file_key: &str,
        resource_type: &str,
        file_name: Option<&str>,
    ) -> Option<(std::path::PathBuf, String)> {
        const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);
        let resp = http
            .get(format!(
                "{RESOURCE_BASE_URL}/{message_id}/resources/{file_key}"
            ))
            .query(&[("type", resource_type)])
            .header("Authorization", format!("Bearer {access_token}"))
            .timeout(DOWNLOAD_TIMEOUT)
            .send()
            .await
            .inspect_err(|e| tracing::debug!(%e, message_id, "feishu media download: request failed"))
            .ok()?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            tracing::debug!(%status, %body, message_id, "feishu media download: http error");
            return None;
        }
        let bytes = resp
            .bytes()
            .await
            .inspect_err(|e| tracing::debug!(%e, message_id, "feishu media download: read body failed"))
            .ok()?;
        if bytes.is_empty() || bytes.len() as u64 > MEDIA_MAX_BYTES {
            tracing::debug!(size = bytes.len(), message_id, "feishu media download: size rejected");
            return None;
        }
        let (mime, ext) = if resource_type == "image" {
            let mime = super::sniff_image_mime(&bytes)?;
            (mime.to_string(), mime.strip_prefix("image/")?.to_string())
        } else {
            Self::media_mime_ext(resource_type, file_name)
        };
        let dir = std::env::temp_dir().join("ava_channel_media");
        let sanitize = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect::<String>();
        let path = dir.join(format!(
            "{}_{}.{}",
            sanitize(message_id),
            sanitize(file_key),
            ext
        ));
        if path.exists() {
            return Some((path, mime));
        }
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(&path, &bytes).ok()?;
        tracing::debug!(message_id, size = bytes.len(), %mime, "feishu media downloaded");
        Some((path, mime))
    }

    /// 非图片类资源按类别/文件名推断 `(mime, ext)`：飞书语音为 opus、视频
    /// 为 mp4；文件按文件名扩展名细化，未知类型回退通用二进制。
    fn media_mime_ext(resource_type: &str, file_name: Option<&str>) -> (String, String) {
        match resource_type {
            "audio" => ("audio/opus".to_string(), "opus".to_string()),
            "video" => ("video/mp4".to_string(), "mp4".to_string()),
            // 文件按扩展名细化（共享表，钉钉同源）。
            _ => super::file_mime_ext(file_name.unwrap_or("")),
        }
    }

    async fn send_message(
        &self,
        receive_id_type: &str,
        receive_id: &str,
        msg_type: &str,
        content: Value,
        parent_id: Option<&str>,
    ) -> Result<String, ChannelError> {
        let token = self.get_token().await?;
        let url = if let Some(p_id) = parent_id {
            format!("https://open.feishu.cn/open-apis/im/v1/messages/{p_id}/reply")
        } else {
            format!(
                "https://open.feishu.cn/open-apis/im/v1/messages?receive_id_type={receive_id_type}"
            )
        };
        let body = if parent_id.is_some() {
            json!({
                "msg_type": msg_type,
                "content": content.to_string(),
            })
        } else {
            json!({
                "receive_id": receive_id,
                "msg_type": msg_type,
                "content": content.to_string(),
            })
        };
        let resp = self
            .http
            .post(url)
            .header("Authorization", format!("Bearer {token}"))
            .json(&body)
            .send()
            .await
            .map_err(|e| ChannelError::Network(e.to_string()))?
            .json::<Value>()
            .await
            .map_err(|e| ChannelError::Platform(e.to_string()))?;
        if resp["code"] == 0 {
            Ok(resp["data"]["message_id"].as_str().unwrap_or("").to_string())
        } else {
            Err(ChannelError::Platform(format!(
                "send message failed: {}",
                resp["msg"]
            )))
        }
    }

    async fn upload_image(&self, file_path: &str) -> Result<String, ChannelError> {
        let token = self.get_token().await?;
        let bytes = std::fs::read(file_path)
            .map_err(|e| ChannelError::Config(format!("read file failed: {e}")))?;
        let form = reqwest::multipart::Form::new()
            .text("image_type", "message")
            .part(
                "image",
                reqwest::multipart::Part::bytes(bytes).file_name("image.png"),
            );
        let resp = self
            .http
            .post("https://open.feishu.cn/open-apis/im/v1/images")
            .header("Authorization", format!("Bearer {token}"))
            .multipart(form)
            .send()
            .await
            .map_err(|e| ChannelError::Network(e.to_string()))?
            .json::<Value>()
            .await
            .map_err(|e| ChannelError::Platform(e.to_string()))?;
        if resp["code"] == 0 {
            Ok(resp["data"]["image_key"].as_str().unwrap_or("").to_string())
        } else {
            Err(ChannelError::Platform(format!(
                "upload image failed: {}",
                resp["msg"]
            )))
        }
    }

    async fn upload_file(&self, file_path: &str) -> Result<String, ChannelError> {
        let token = self.get_token().await?;
        let path = std::path::Path::new(file_path);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        let bytes = std::fs::read(file_path)
            .map_err(|e| ChannelError::Config(format!("read file failed: {e}")))?;
        let form = reqwest::multipart::Form::new()
            .text("file_type", "stream")
            .text("file_name", file_name.clone())
            .part("file", reqwest::multipart::Part::bytes(bytes).file_name(file_name));
        let resp = self
            .http
            .post("https://open.feishu.cn/open-apis/im/v1/files")
            .header("Authorization", format!("Bearer {token}"))
            .multipart(form)
            .send()
            .await
            .map_err(|e| ChannelError::Network(e.to_string()))?
            .json::<Value>()
            .await
            .map_err(|e| ChannelError::Platform(e.to_string()))?;
        if resp["code"] == 0 {
            Ok(resp["data"]["file_key"].as_str().unwrap_or("").to_string())
        } else {
            Err(ChannelError::Platform(format!(
                "upload file failed: {}",
                resp["msg"]
            )))
        }
    }

    async fn update_message(&self, message_id: &str, msg_type: &str, content: Value) -> Result<(), ChannelError> {
        let token = self.get_token().await?;
        let body = json!({
            "msg_type": msg_type,
            "content": content.to_string(),
        });
        let resp = self
            .http
            .patch(format!(
                "https://open.feishu.cn/open-apis/im/v1/messages/{message_id}"
            ))
            .header("Authorization", format!("Bearer {token}"))
            .json(&body)
            .send()
            .await
            .map_err(|e| ChannelError::Network(e.to_string()))?
            .json::<Value>()
            .await
            .map_err(|e| ChannelError::Platform(e.to_string()))?;
        if resp["code"] == 0 {
            Ok(())
        } else {
            Err(ChannelError::Platform(format!(
                "update message failed: {}",
                resp["msg"]
            )))
        }
    }

    fn receive_id_type(target_id: &str) -> &'static str {
        if target_id.starts_with("oc_") {
            "chat_id"
        } else {
            "open_id"
        }
    }

    /// 建连 + 监听（含 token、endpoint 获取与 WS 帧循环）。
    ///
    /// 参数均为 WS 任务长期持有的独立共享句柄，聚合为结构体不减少本质复杂度，
    /// 显式豁免参数数检查。
    #[allow(clippy::too_many_arguments)]
    async fn connect_and_listen(
        app_id: &str,
        app_secret: &str,
        http: reqwest::Client,
        token: Arc<Mutex<Option<(String, Instant)>>>,
        event_tx: SharedChannelEventTx,
        ws_connected: Arc<AtomicBool>,
        name_cache: SharedNameCache,
        bot_open_id: Arc<Mutex<Option<String>>>,
        shutdown_rx: &mut broadcast::Receiver<()>,
    ) -> Result<(), ChannelError> {
        let access_token = {
            let cached = {
                let lock = token.lock().await;
                lock.as_ref()
                    .filter(|(t, e)| !t.trim().is_empty() && e.elapsed() < Duration::from_secs(TOKEN_CACHE_SECS))
                    .map(|(t, _)| t.clone())
            };
            match cached {
                Some(t) => t,
                None => {
                    let body = json!({ "app_id": app_id, "app_secret": app_secret });
                    let resp = http
                        .post(TOKEN_URL)
                        .json(&body)
                        .send()
                        .await
                        .map_err(|e| ChannelError::Network(e.to_string()))?
                        .json::<Value>()
                        .await
                        .map_err(|e| ChannelError::Platform(e.to_string()))?;
                    let t = resp["tenant_access_token"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| {
                            ChannelError::Auth(format!(
                                "tenant_access_token missing: code={} msg={}",
                                resp["code"],
                                resp["msg"].as_str().unwrap_or("")
                            ))
                        })?
                        .to_string();
                    // 网络调用完成后重新加锁写入缓存。
                    *token.lock().await = Some((t.clone(), Instant::now()));
                    t
                }
            }
        };
        let _ = access_token;

        let body = json!({ "AppID": app_id, "AppSecret": app_secret });
        let mut ws_url: Option<String> = None;
        let mut ping_interval = DEFAULT_PING_INTERVAL_SECS;
        for url in [ENDPOINT_URL, ENDPOINT_URL_ALT] {
            match http
                .post(url)
                .header("locale", "zh")
                .header("User-Agent", ENDPOINT_USER_AGENT)
                .json(&body)
                .send()
                .await
            {
                Ok(resp) => {
                    let text = resp.text().await.unwrap_or_default();
                    let data: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    let code = data["code"].as_i64().unwrap_or(-1);
                    if code == 0 || code == 9499 {
                        ws_url = data["data"]["URL"].as_str().map(std::string::ToString::to_string);
                        if let Some(pi) = data["data"]["ClientConfig"]["PingInterval"].as_u64() {
                            ping_interval = pi.max(5);
                        }
                        if ws_url.is_some() {
                            break;
                        }
                    }
                }
                Err(e) => {
                    tracing::debug!(%e, %url, "feishu endpoint request failed");
                }
            }
        }
        let ws_url = ws_url.ok_or_else(|| {
            ChannelError::Platform("failed to get feishu websocket endpoint".to_string())
        })?;
        // ping 帧需携带 URL query 中的 service_id（数值形态）。
        let service_id: i32 = query_param(&ws_url, "service_id")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        tracing::debug!(%ws_url, ping_interval, "feishu connecting");
        let (ws_stream, _) = tokio::time::timeout(WS_CONNECT_TIMEOUT, connect_async(&ws_url))
            .await
            .map_err(|_| ChannelError::Network(format!("ws connect timeout ({WS_CONNECT_TIMEOUT:?})")))?
            .map_err(|e| ChannelError::Network(format!("ws connect: {e}")))?;
        let (mut ws_write, mut ws_read) = ws_stream.split();
        // WS 已建立：置位连接态（连接退出后由重试循环复位）。
        ws_connected.store(true, Ordering::Release);
        tracing::info!("feishu ws established");
        // 客户端主动 ping（连接建立后立即发首个 ping，
        // 之后每 ClientConfig.PingInterval 秒一次；服务端不主动 ping，会话
        // 依赖客户端 ping 维持并绑定事件路由）。interval 首个 tick 立即完成，
        // 恰好实现「建连即 ping」。
        let mut ping_tick = tokio::time::interval(Duration::from_secs(ping_interval));
        ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                msg = ws_read.next() => {
                    match msg {
                        Some(Ok(WsMessage::Binary(bin))) => {
                            if let Ok(frame) = PbFrame::decode(bin.clone()) {
                                let msg_type = frame.headers.iter()
                                    .find(|h| h.key == "type")
                                    .map(|h| h.value.as_str())
                                    .unwrap_or("");
                                tracing::debug!(seq_id = frame.seq_id, method = frame.method, msg_type = %msg_type, len = bin.len(), "feishu frame");
                                let mut reply = PbFrame {
                                    seq_id: frame.seq_id,
                                    log_id: frame.log_id,
                                    service: frame.service,
                                    method: frame.method,
                                    headers: vec![],
                                    ..Default::default()
                                };
                                if frame.method == 1 && msg_type == "event" {
                                    // 先回事件 ack（携带原事件头并追加
                                    // biz_rt，payload 为 `{"code":200}`），再做业务解析——
                                    // 发送者姓名解析（超时上限 3s）不得延迟协议应答。
                                    reply.method = 1;
                                    reply.headers = frame.headers.clone();
                                    reply.headers.push(PbHeader { key: "biz_rt".to_string(), value: "0".to_string() });
                                    reply.payload = br#"{"code":200}"#.to_vec();
                                    let mut out = Vec::new();
                                    if reply.encode(&mut out).is_ok() {
                                        let _ = ws_write.send(WsMessage::Binary(out.into())).await;
                                    }
                                    if let Some(payload) = frame.payload.as_slice().get(..) {
                                        if let Ok(mut json_payload) = serde_json::from_slice::<Value>(payload) {
                                            tracing::debug!(header_type = %msg_type, "feishu event received");

                                            // emit 阶段实时取 token（带缓存）：建连捕获的
                                            // token 跨 2h TTL 过期后，资源下载/联系人解析
                                            // 会 400；刷新失败退回旧 token 不阻塞。
                                            let access_token = match Self::obtain_access_token(
                                                &http,
                                                app_id,
                                                app_secret,
                                                &token,
                                            )
                                            .await
                                            {
                                                Some(t) => t,
                                                None => access_token.clone(),
                                            };
                                            // 发送者姓名解析（contact API + TTL/负缓存）：
                                            // 注入 raw 供归一化填充 display_name；缓存命中零开销。
                                            if let Some(sender_id) = json_payload
                                                .pointer("/event/sender/sender_id/open_id")
                                                .and_then(Value::as_str)
                                                .filter(|s| !s.is_empty())
                                            {
                                                if let Some(name) = Self::resolve_user_name(
                                                    &http,
                                                    &access_token,
                                                    &name_cache,
                                                    sender_id,
                                                )
                                                .await
                                                {
                                                    json_payload["event"]["sender"]["ava_display_name"] =
                                                        Value::String(name);
                                                }
                                            }
                                            // 机器人自身 open_id：归一化层据此生成
                                            // mentioned_me 结构化信号（懒加载，进程内缓存）。
                                            if let Some(bot_id) = Self::fetch_bot_open_id(
                                                &http,
                                                &access_token,
                                                &bot_open_id,
                                            )
                                            .await
                                            {
                                                json_payload["ava_bot_open_id"] = Value::String(bot_id);
                                            }
                                            // 图片/表情包/富文本内嵌图/音频/文件/视频：下载资源到
                                            // 本地并注入 ava_attachments，归一化映射为
                                            // msg.attachments（server 层转多模态输入块进模型）。
                                            // 下载失败退化为占位文本，不阻塞入站流程。
                                            let inner_msg_type = json_payload
                                                .pointer("/event/message/message_type")
                                                .and_then(Value::as_str)
                                                .unwrap_or("");
                                            let content_json = json_payload
                                                .pointer("/event/message/content")
                                                .and_then(Value::as_str)
                                                .and_then(|s| serde_json::from_str::<Value>(s).ok());
                                            // 待下载资源：(file_key, resource_type, file_name)，
                                            // resource_type 同时作为附件 kind（image/audio/video/file）。
                                            let resources: Vec<(String, &'static str, Option<String>)> =
                                                match inner_msg_type {
                                                    "image" | "sticker" => content_json
                                                        .as_ref()
                                                        .and_then(|c| c["image_key"].as_str())
                                                        .map(|k| vec![(k.to_string(), "image", None)])
                                                        .unwrap_or_default(),
                                                    "post" => content_json
                                                        .as_ref()
                                                        .map(Self::collect_post_image_keys)
                                                        .unwrap_or_default()
                                                        .into_iter()
                                                        .map(|k| (k, "image", None))
                                                        .collect(),
                                                    "audio" => content_json
                                                        .as_ref()
                                                        .and_then(|c| c["file_key"].as_str())
                                                        .map(|k| vec![(k.to_string(), "audio", None)])
                                                        .unwrap_or_default(),
                                                    "media" => content_json
                                                        .as_ref()
                                                        .and_then(|c| {
                                                            c["file_key"].as_str().map(|k| {
                                                                (
                                                                    k.to_string(),
                                                                    "video",
                                                                    c["file_name"]
                                                                        .as_str()
                                                                        .map(str::to_string),
                                                                )
                                                            })
                                                        })
                                                        .map(|t| vec![t])
                                                        .unwrap_or_default(),
                                                    "file" => content_json
                                                        .as_ref()
                                                        .and_then(|c| {
                                                            c["file_key"].as_str().map(|k| {
                                                                (
                                                                    k.to_string(),
                                                                    "file",
                                                                    c["file_name"]
                                                                        .as_str()
                                                                        .map(str::to_string),
                                                                )
                                                            })
                                                        })
                                                        .map(|t| vec![t])
                                                        .unwrap_or_default(),
                                                    _ => Vec::new(),
                                                };
                                            let message_id = json_payload
                                                .pointer("/event/message/message_id")
                                                .and_then(Value::as_str)
                                                .map(str::to_string);
                                            if let (false, Some(message_id)) =
                                                (resources.is_empty(), message_id)
                                            {
                                                let mut attachments = Vec::new();
                                                for (file_key, resource_type, file_name) in &resources {
                                                    if let Some((path, mime)) = Self::download_message_resource(
                                                        &http,
                                                        &access_token,
                                                        &message_id,
                                                        file_key,
                                                        resource_type,
                                                        file_name.as_deref(),
                                                    )
                                                    .await
                                                    {
                                                        attachments.push(json!({
                                                            "kind": resource_type,
                                                            "path": path.display().to_string(),
                                                            "mime": mime,
                                                            "name": file_name,
                                                        }));
                                                    }
                                                }
                                                if !attachments.is_empty() {
                                                    json_payload["ava_attachments"] =
                                                        Value::Array(attachments);
                                                }
                                            }
                                            emit(&event_tx, (ChannelKind::new(ChannelKind::FEISHU), json_payload));
                                        }
                                    }
                                } else if frame.method == 0 && msg_type == "pong" {
                                    // 服务端对客户端 ping 的应答；payload 含最新
                                    // PingInterval/Reconnect 配置（动态调整暂缓）。
                                    tracing::debug!(len = bin.len(), "feishu pong received");
                                } else if frame.method == 0 && msg_type == "ping" {
                                    reply.method = 0;
                                    reply.headers.push(PbHeader { key: "type".to_string(), value: "pong".to_string() });
                                    let mut out = Vec::new();
                                    if reply.encode(&mut out).is_ok() {
                                        let _ = ws_write.send(WsMessage::Binary(out.into())).await;
                                    }
                                } else {
                                    tracing::debug!(method = frame.method, msg_type = %msg_type, "feishu frame unhandled");
                                }
                            }
                        }
                        Some(Ok(WsMessage::Close(frame))) => {
                            match frame.as_ref() {
                                Some(f) => {
                                    tracing::info!(code = u16::from(f.code), reason = %f.reason.as_str(), "feishu ws close frame");
                                }
                                None => tracing::info!("feishu ws close frame (no payload)"),
                            }
                            return Ok(());
                        }
                        Some(Err(e)) => return Err(ChannelError::Network(format!("ws: {e}"))),
                        None => return Ok(()),
                        _ => {}
                    }
                }
                _ = ping_tick.tick() => {
                    let ping = PbFrame {
                        seq_id: 0,
                        log_id: 0,
                        service: service_id,
                        method: 0,
                        headers: vec![PbHeader { key: "type".to_string(), value: "ping".to_string() }],
                        ..Default::default()
                    };
                    let mut out = Vec::new();
                    if ping.encode(&mut out).is_ok()
                        && ws_write.send(WsMessage::Binary(out.into())).await.is_err()
                    {
                        return Ok(());
                    }
                }
                _ = shutdown_rx.recv() => {
                    let _ = ws_write.close().await;
                    return Ok(());
                }
            }
        }
    }
}

/// 从 URL query 中提取指定参数值（用于端点 URL 的 service_id 等字段）。
fn query_param(url: &str, key: &str) -> Option<String> {
    url.split('?').nth(1)?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| v.to_string())
    })
}

fn emit(tx: &SharedChannelEventTx, evt: (ChannelKind, Value)) {
    if let Ok(tx_lock) = tx.lock() {
        if let Some(tx) = tx_lock.as_ref() {
            let _ = tx.send(evt);
        }
    }
}

impl ChannelAdapter for FeishuAdapter {
    fn channel(&self) -> ChannelKind {
        ChannelKind::new(ChannelKind::FEISHU)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities::feishu()
    }

    fn start(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move {
            self.stop().await?;
            let app_id = self.config.app_id.clone();
            let app_secret = self.config.app_secret.clone().unwrap_or_default();
            let http = self.http.clone();
            let token = self.token.clone();
            let event_tx = self.event_tx.clone();
            let auth_failures = self.auth_failures.clone();
            let ws_connected = self.ws_connected.clone();
            let name_cache = self.name_cache.clone();
            let bot_open_id = self.bot_open_id.clone();
            let (shutdown_tx, mut shutdown_rx) = broadcast::channel(1);
            {
                let mut lock = self.shutdown_tx.lock().await;
                *lock = Some(shutdown_tx);
            }
            tokio::spawn(async move {
                let mut backoff = Duration::from_secs(5);
                loop {
                    if shutdown_rx.try_recv().is_ok() {
                        break;
                    }
                    let attempt_started = std::time::Instant::now();
                    let result = Self::connect_and_listen(
                        &app_id,
                        &app_secret,
                        http.clone(),
                        token.clone(),
                        event_tx.clone(),
                        ws_connected.clone(),
                        name_cache.clone(),
                        bot_open_id.clone(),
                        &mut shutdown_rx,
                    )
                    .await;
                    // 建连成功的置位在连接退出（Close/断开/停止）后复位。
                    ws_connected.store(false, Ordering::Release);
                    match result {
                        Ok(()) => {
                            // 正常关闭（服务端 Close / 流结束）：视为瞬态，退避后重连；
                            // 存活 <60s 视为快速拒绝，指数退避（上限 60s）防止高频
                            // 重连触发服务端连接数限制；存活健康则复位退避。
                            let lived = attempt_started.elapsed();
                            backoff = if lived >= Duration::from_secs(60) {
                                Duration::from_secs(5)
                            } else {
                                (backoff * 2).min(Duration::from_secs(60))
                            };
                            tracing::info!(lived_ms = u64::try_from(lived.as_millis()).unwrap_or(u64::MAX), retry_in = backoff.as_secs(), "feishu ws closed, reconnecting");
                            tokio::time::sleep(backoff).await;
                        }
                        Err(ChannelError::Auth(_)) => {
                            // 建连内联取 token 的认证失败：计入连续失败（成功后清零）。
                            let n = auth_failures.fetch_add(1, Ordering::Relaxed) + 1;
                            if n == AUTH_FAILURE_THRESHOLD {
                                tracing::warn!(n, "feishu auth failures reached threshold");
                            }
                            tracing::warn!(n, "feishu auth failed, retry in 5s");
                            tokio::time::sleep(Duration::from_secs(5)).await;
                        }
                        Err(e) => {
                            tracing::warn!(%e, "feishu connection error, retry in 5s");
                            tokio::time::sleep(Duration::from_secs(5)).await;
                        }
                    }
                }
            });
            Ok(())
        })
    }

    fn stop(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move {
            let mut lock = self.shutdown_tx.lock().await;
            if let Some(tx) = lock.take() {
                let _ = tx.send(());
            }
            Ok(())
        })
    }

    fn test_connection(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move { self.get_token().await.map(|_| ()) })
    }

    fn send_text<'a>(
        &'a self,
        target_id: &'a str,
        content: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let rt = Self::receive_id_type(target_id);
            self.send_message(rt, target_id, "text", json!({ "text": content }), None)
                .await
        })
    }

    fn reply_text<'a>(
        &'a self,
        message_id: &'a str,
        content: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            self.send_message("", "", "text", json!({ "text": content }), Some(message_id))
                .await
        })
    }

    fn send_card<'a>(
        &'a self,
        target_id: &'a str,
        card: Value,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let rt = Self::receive_id_type(target_id);
            self.send_message(rt, target_id, "interactive", card, None).await
        })
    }

    fn update_card<'a>(
        &'a self,
        message_id: &'a str,
        card: Value,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.update_message(message_id, "interactive", card).await })
    }

    fn send_delta<'a>(
        &'a self,
        target_id: &'a str,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.stream_card_append(target_id, Some(text), None).await })
    }

    fn send_reasoning_delta<'a>(
        &'a self,
        target_id: &'a str,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.stream_card_append(target_id, None, Some(text)).await })
    }

    fn send_tool_status<'a>(
        &'a self,
        target_id: &'a str,
        tool_name: &'a str,
        args: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            self.send_tool_status_inner(target_id, tool_name, args).await
        })
    }

    fn send_end<'a>(
        &'a self,
        target_id: &'a str,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.stream_card_finish(target_id, text).await })
    }

    fn add_typing_reaction<'a>(
        &'a self,
        target_id: &'a str,
        message_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            self.add_typing_reaction_inner(target_id, message_id).await
        })
    }

    fn remove_typing_reaction<'a>(
        &'a self,
        target_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.remove_typing_reaction_inner(target_id).await })
    }

    fn clear_stream_state<'a>(
        &'a self,
        target_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            self.stream_cards.lock().await.remove(target_id);
            Ok(())
        })
    }

    fn send_file<'a>(
        &'a self,
        target_id: &'a str,
        file_path: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let rt = Self::receive_id_type(target_id);
            let extension = std::path::Path::new(file_path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();
            if matches!(extension.as_str(), "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp") {
                let image_key = self.upload_image(file_path).await?;
                self.send_message(rt, target_id, "image", json!({ "image_key": image_key }), None)
                    .await
            } else {
                let file_key = self.upload_file(file_path).await?;
                self.send_message(rt, target_id, "file", json!({ "file_key": file_key }), None)
                    .await
            }
        })
    }

    fn get_group_members<'a>(
        &'a self,
        group_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let token = self.get_token().await?;
            let resp = self
                .http
                .get(format!(
                    "https://open.feishu.cn/open-apis/im/v1/chats/{group_id}/members"
                ))
                .query(&[("page_size", "100")])
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .await
                .map_err(|e| ChannelError::Network(e.to_string()))?
                .json::<Value>()
                .await
                .map_err(|e| ChannelError::Platform(e.to_string()))?;
            if resp["code"] == 0 {
                Ok(resp["data"].clone())
            } else {
                Err(ChannelError::Platform(format!(
                    "get group members failed: {}",
                    resp["msg"]
                )))
            }
        })
    }

    fn get_user_info<'a>(
        &'a self,
        user_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let token = self.get_token().await?;
            let resp = self
                .http
                .get(format!("{CONTACT_USER_URL}/{user_id}"))
                .query(&[("user_id_type", "open_id")])
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .await
                .map_err(|e| ChannelError::Network(e.to_string()))?
                .json::<Value>()
                .await
                .map_err(|e| ChannelError::Platform(e.to_string()))?;
            if resp["code"] == 0 {
                Ok(resp["data"]["user"].clone())
            } else {
                Err(ChannelError::Platform(format!(
                    "get user info failed: {}",
                    resp["msg"]
                )))
            }
        })
    }

    fn get_chat_info<'a>(
        &'a self,
        chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let token = self.get_token().await?;
            let resp = self
                .http
                .get(format!(
                    "https://open.feishu.cn/open-apis/im/v1/chats/{chat_id}"
                ))
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .await
                .map_err(|e| ChannelError::Network(e.to_string()))?
                .json::<Value>()
                .await
                .map_err(|e| ChannelError::Platform(e.to_string()))?;
            if resp["code"] == 0 {
                Ok(resp["data"].clone())
            } else {
                Err(ChannelError::Platform(format!(
                    "get chat info failed: {}",
                    resp["msg"]
                )))
            }
        })
    }

    fn get_group_bots<'a>(
        &'a self,
        group_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let token = self.get_token().await?;
            let resp = self
                .http
                .get(format!(
                    "https://open.feishu.cn/open-apis/im/v1/chats/{group_id}"
                ))
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .await
                .map_err(|e| ChannelError::Network(e.to_string()))?
                .json::<Value>()
                .await
                .map_err(|e| ChannelError::Platform(e.to_string()))?;
            if resp["code"] == 0 {
                Ok(resp["data"].clone())
            } else {
                Err(ChannelError::Platform(format!(
                    "get group info failed: {}",
                    resp["msg"]
                )))
            }
        })
    }

    fn set_event_sender(&self, tx: UnboundedSender<(ChannelKind, Value)>) {
        if let Ok(mut lock) = self.event_tx.lock() {
            *lock = Some(tx);
        }
    }
}

#[cfg(test)]
#[path = "feishu_tests.rs"]
mod tests;
