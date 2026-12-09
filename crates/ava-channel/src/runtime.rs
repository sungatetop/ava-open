//! 运行时：去重、会话锁、归一化纯函数与事件监听/派发。
//!
//! 事件流（入站）：适配器 → `ChannelManager` 事件通道 → 本模块 `normalize_*_payload`
//! 归一化 → `ChannelBus` 入站 → 去重 → 会话锁 → `ChannelRouter::dispatch_inbound`。
//! 事件流（出站）：`ChannelBus` 出站事件 → 按 channel 取适配器 →
//! [`crate::outbound::OutboundDispatcher`] 按事件语义调用适配器钩子发送。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::adapter::ChannelError;
use crate::bus::{ChannelBus, ChannelEvent};
use crate::manager::ChannelManager;
use crate::model::{
    AttachmentKind, ChannelKind, ChannelSender, ConversationKey, ConversationKind, InboundMessage,
    MessageKind, RemoteAttachment,
};
use crate::outbound::OutboundDispatcher;
use crate::router::ChannelRouter;

/// 入站消息去重缓存（按 `dedupe_key`，默认 TTL 5 分钟）。
pub struct DedupCache {
    inner: StdMutex<HashMap<String, Instant>>,
    ttl: Duration,
}

impl Default for DedupCache {
    fn default() -> Self {
        Self::new(Duration::from_secs(5 * 60))
    }
}

impl DedupCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            inner: StdMutex::new(HashMap::new()),
            ttl,
        }
    }

    /// 检查并标记：`true`=首次出现（应处理），`false`=TTL 内重复（应丢弃）。
    pub fn check_and_mark(&self, key: &str) -> bool {
        let now = Instant::now();
        // 锁中毒时保守返回 false（丢弃），避免 unwrap。
        let mut inner = match self.inner.lock() {
            Ok(guard) => guard,
            Err(_) => return false,
        };
        if let Some(seen) = inner.get(key) {
            if now.duration_since(*seen) < self.ttl {
                return false;
            }
        }
        inner.insert(key.to_string(), now);
        if inner.len() > 4096 {
            inner.retain(|_, t| now.duration_since(*t) < self.ttl);
        }
        true
    }

    /// 清理过期条目。
    pub fn prune(&self) {
        let now = Instant::now();
        // 锁中毒时跳过清理。
        if let Ok(mut inner) = self.inner.lock() {
            inner.retain(|_, t| now.duration_since(*t) < self.ttl);
        }
    }
}

/// 会话锁：按 [`ConversationKey`] 粒度互斥，防止同一会话并发处理。
#[derive(Default)]
pub struct ConversationLocks {
    inner: StdMutex<HashMap<ConversationKey, Arc<tokio::sync::Mutex<()>>>>,
}

impl ConversationLocks {
    pub fn new() -> Self {
        Self::default()
    }

    /// 获取会话锁。返回 `OwnedMutexGuard`：其内部持有 Arc，生命周期与调用点无关，
    /// 规避「返回借用局部 Arc 的 guard」自引用问题（`lock_owned` 自带所有权）。
    pub async fn lock(&self, key: &ConversationKey) -> tokio::sync::OwnedMutexGuard<()> {
        let mutex = match self.inner.lock() {
            Ok(mut inner) => inner
                .entry(key.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone(),
            // 锁中毒：退化为独立互斥体，保证并发安全。
            Err(_) => Arc::new(tokio::sync::Mutex::new(())),
        };
        mutex.lock_owned().await
    }
}

// --- 归一化纯函数（无副作用，便于单元测试） ---

/// 钉钉卡片回调 topic（互动卡片「回传请求」，Stream 模式，固定值；
/// 来源：open.dingtalk.com「事件回调 / 智能交互回调」）。
const DINGTALK_CARD_CALLBACK_TOPIC: &str = "/v1.0/card/instances/callback";

/// 卡片回调按钮 value 的优先提取键序：按钮回传参数对象中的命令文本
/// 候选键（模板按这些键配置 value 时直接取文本，否则回落参数对象 JSON）。
const CARD_CALLBACK_TEXT_KEYS: &[&str] = &["text", "action", "value", "command"];

/// 按渠道分发到对应的归一化函数。
///
/// 渠道名已动态化：`as_str()` 精确匹配内建平台，未内建的渠道由适配器层
/// 在 `start_channel_runtime` 中经「适配器自报归一化」路由。
pub fn normalize(channel: &ChannelKind, payload: &Value) -> Result<InboundMessage, ChannelError> {
    match channel.as_str() {
        ChannelKind::WECHAT => normalize_wechat_payload(payload),
        ChannelKind::DINGTALK => normalize_dingtalk_payload(payload),
        ChannelKind::FEISHU => normalize_feishu_payload(payload),
        other => Err(ChannelError::Unknown(format!(
            "no normalizer registered for channel: {other}"
        ))),
    }
}

/// 微信：适配器发出的事件 payload。
///
/// ```json
/// { "platform": "wechat", "from_user_id": "...", "content": "...",
///   "context_token": "...", "message_id": "...", "item_list": [...] }
/// ```
pub fn normalize_wechat_payload(payload: &Value) -> Result<InboundMessage, ChannelError> {
    let from_user_id = required_str(payload, "from_user_id")?;
    let message_id = required_str(payload, "message_id")?;
    let content = payload["content"].as_str().unwrap_or("").to_string();
    // 纯媒体消息无文本正文：有 ava_attachments 时放行（说明文案由 server 层生成）。
    let has_media = payload["ava_attachments"]
        .as_array()
        .is_some_and(|a| !a.is_empty());
    if content.is_empty() && !has_media {
        return Err(ChannelError::Unknown("wechat empty content".into()));
    }
    let sender_id = from_user_id.to_string();
    let mut msg = InboundMessage::new(
        ChannelKind::new(ChannelKind::WECHAT),
        "default",
        message_id,
        from_user_id,
        ConversationKind::Direct,
        ChannelSender {
            id: sender_id,
            display_name: None,
            tenant_id: None,
            raw: payload.get("item_list").cloned(),
        },
        content,
        payload.clone(),
    );
    // 适配器（item 循环内）下载的媒体 → 附件（与飞书/钉钉共用注入约定）。
    push_ava_attachments(&mut msg, payload);
    msg.wants_stream = true;
    Ok(msg)
}

/// 钉钉：适配器发出的是完整 Stream 帧，`data` 为 JSON 字符串。
///
/// 机器人消息帧（topic `/v1.0/im/bot/messages/get`）：
///
/// ```json
/// { "specVersion": "...", "type": "CALLBACK",
///   "headers": { "messageId": "...", "topic": "/v1.0/im/bot/messages/get" },
///   "data": "{ \"msgId\": ..., \"conversationId\": \"cid...\",
///             \"conversationType\": \"1|2\", \"msgtype\": \"text\",
///             \"text\": {\"content\": \"...\"}, \"senderStaffId\": ... }" }
/// ```
///
/// 卡片回调帧（topic `/v1.0/card/instances/callback`，按钮「回传请求」）
/// 由 [`normalize_dingtalk_card_callback`] 归一为标准入站消息。
pub fn normalize_dingtalk_payload(payload: &Value) -> Result<InboundMessage, ChannelError> {
    // 卡片回调帧：归一为标准入站消息（text = 按钮 value/命令文本），复用
    // 现有入站通路（审批回填 / 命令处理无需新分发分支）。
    if payload["headers"]["topic"].as_str() == Some(DINGTALK_CARD_CALLBACK_TOPIC) {
        return normalize_dingtalk_card_callback(payload);
    }
    let data_str = payload["data"].as_str().ok_or_else(|| {
        ChannelError::Unknown("dingtalk payload missing data".into())
    })?;
    let data: Value = serde_json::from_str(data_str)
        .map_err(|e| ChannelError::Unknown(format!("dingtalk data parse: {e}")))?;
    let message_id = required_str(&data, "msgId")?;
    let conversation_id = required_str(&data, "conversationId")?;
    let msg_type = data["msgtype"].as_str().unwrap_or("text");
    let conversation_kind = match data["conversationType"].as_str() {
        Some("2") => ConversationKind::Group,
        Some("1") => ConversationKind::Direct,
        _ => ConversationKind::Unknown,
    };
    let (content, message_kind) = extract_dingtalk_content(&data, msg_type);
    // 纯媒体消息无文本正文：有 ava_attachments 时放行（说明文案由 server 层生成）。
    let has_media = data["ava_attachments"]
        .as_array()
        .is_some_and(|a| !a.is_empty());
    if content.is_empty() && !has_media {
        return Err(ChannelError::Unknown("dingtalk empty content".into()));
    }
    let mut msg = InboundMessage::new(
        ChannelKind::new(ChannelKind::DINGTALK),
        "default",
        message_id,
        conversation_id,
        conversation_kind,
        ChannelSender {
            id: data["senderStaffId"].as_str().unwrap_or("").to_string(),
            display_name: data["senderNick"].as_str().map(std::string::ToString::to_string),
            tenant_id: data["senderCorpId"].as_str().map(std::string::ToString::to_string),
            raw: Some(data.clone()),
        },
        content,
        payload.clone(),
    );
    msg.message_kind = message_kind;
    msg.wants_stream = true;
    // 适配器（WS 循环内）下载的媒体 → 附件（与飞书共用注入约定）。
    push_ava_attachments(&mut msg, &data);
    Ok(msg)
}

/// 钉钉卡片回调归一（Stream 帧 `headers.topic = /v1.0/card/instances/callback`）。
///
/// 官方请求字段（open.dingtalk.com「事件回调」Stream 模式）：`type`
/// （`actionCallback` = 事件回调）、`outTrackId`（回调卡片 id）、`userId`/
/// `corpId`、`content`（JSONString：`{cardPrivateData: {actionIds, params}}`，
/// `params` 为按钮配置的回传参数）。机器人投放的卡片回调帧另带会话上下文
/// （`conversationId`/`conversationType`/`senderStaffId`/`senderNick`），
/// 缺失时回退建卡 `openSpaceId` 后缀（群 `dtv1.card//IM_GROUP.{cid}` /
/// 单聊 `dtv1.card//IM_ROBOT.{staffId}`）解析。
///
/// 归一策略：按钮回调 → 标准入站消息，text = 按钮 value
/// 命令文本。确定性：无法识别（data 解析失败 / 非 `actionCallback` / 缺
/// 会话或消息 id）记 warn 后忽略；按钮 value 为空不入站（适配器对回调帧
/// 已无条件 ACK）。
fn normalize_dingtalk_card_callback(payload: &Value) -> Result<InboundMessage, ChannelError> {
    let data_str = payload["data"].as_str().ok_or_else(|| {
        tracing::warn!("dingtalk card callback: missing data, skipped");
        ChannelError::Unknown("dingtalk card callback missing data".into())
    })?;
    let data: Value = serde_json::from_str(data_str).map_err(|e| {
        tracing::warn!(%e, "dingtalk card callback: data parse failed, skipped");
        ChannelError::Unknown(format!("dingtalk card callback data parse: {e}"))
    })?;
    if data["type"].as_str() != Some("actionCallback") {
        let kind = data["type"].as_str().unwrap_or("<missing>");
        tracing::warn!(kind, "dingtalk card callback: unrecognized type, skipped");
        return Err(ChannelError::Unknown(format!(
            "dingtalk card callback unsupported type: {kind}"
        )));
    }
    let params = dingtalk_card_callback_params(&data);
    let Some(text) = params.as_ref().and_then(card_callback_command_text) else {
        // 按钮 value 为空：不入站、仅 ACK（适配器对回调帧无条件 ACK）。
        return Err(ChannelError::Unknown(
            "dingtalk card callback empty value".into(),
        ));
    };
    let message_id = payload["headers"]["messageId"]
        .as_str()
        .or_else(|| data["cardBizId"].as_str())
        .or_else(|| data["outTrackId"].as_str())
        .unwrap_or_default();
    // 会话与发送者：回调帧携带的会话上下文优先，缺失时回退 openSpaceId。
    let space_target = data["openSpaceId"]
        .as_str()
        .and_then(dingtalk_open_space_target);
    let conversation_id = data["conversationId"]
        .as_str()
        .or_else(|| data["openConversationId"].as_str())
        .or_else(|| space_target.map(|(_, id)| id))
        .unwrap_or_default();
    let sender_id = data["senderStaffId"]
        .as_str()
        .or_else(|| data["userId"].as_str())
        .map_or_else(
            || match space_target {
                // 单聊空间后缀即发送者 staffId；群聊后缀是会话 id，不作发送者。
                Some(("IM_ROBOT", id)) => id.to_string(),
                _ => String::new(),
            },
            std::string::ToString::to_string,
        );
    if message_id.is_empty() || conversation_id.is_empty() {
        tracing::warn!(
            %message_id, %conversation_id,
            "dingtalk card callback: missing message/conversation id, skipped"
        );
        return Err(ChannelError::Unknown(
            "dingtalk card callback missing message/conversation id".into(),
        ));
    }
    let conversation_kind = match data["conversationType"].as_str() {
        Some("2") => ConversationKind::Group,
        Some("1") => ConversationKind::Direct,
        _ => match space_target {
            Some(("IM_GROUP", _)) => ConversationKind::Group,
            Some(("IM_ROBOT", _)) => ConversationKind::Direct,
            // dingtalk_open_space_target 只产出上述两标记；其余形态（含 None）未知。
            _ => ConversationKind::Unknown,
        },
    };
    Ok(InboundMessage::new(
        ChannelKind::new(ChannelKind::DINGTALK),
        "default",
        message_id,
        conversation_id,
        conversation_kind,
        ChannelSender {
            id: sender_id,
            display_name: data["senderNick"]
                .as_str()
                .map(std::string::ToString::to_string),
            tenant_id: data["senderCorpId"]
                .as_str()
                .or_else(|| data["corpId"].as_str())
                .map(std::string::ToString::to_string),
            raw: Some(data.clone()),
        },
        text,
        payload.clone(),
    ))
}

/// 从回调 `data` 提取按钮回传参数对象（`cardPrivateData.params`）：
/// `content` 为 JSONString（官方 Stream 契约），部分形态直接内联
/// `cardPrivateData`（兜底）；均无有效对象返回 `None`。
fn dingtalk_card_callback_params(data: &Value) -> Option<Value> {
    let is_nonempty_object = |v: &Value| v.as_object().is_some_and(|m| !m.is_empty());
    let content = data["content"].as_str()?;
    let parsed: Value = serde_json::from_str(content).ok()?;
    let params = &parsed["cardPrivateData"]["params"];
    if is_nonempty_object(params) {
        return Some(params.clone());
    }
    let inline = &data["cardPrivateData"]["params"];
    is_nonempty_object(inline).then(|| inline.clone())
}

/// 按钮命令文本：[`CARD_CALLBACK_TEXT_KEYS`] 优先键序取首个非空字符串值；
/// 无命中回落整个参数对象的紧凑 JSON（`serde_json::Map` 键序确定），
/// 保证按钮配置的任意 value 都有确定性的文本形态。
fn card_callback_command_text(params: &Value) -> Option<String> {
    if let Some(text) = CARD_CALLBACK_TEXT_KEYS
        .iter()
        .find_map(|k| params[*k].as_str().filter(|s| !s.is_empty()))
    {
        return Some(text.to_string());
    }
    serde_json::to_string(params).ok()
}

/// 解析建卡 `openSpaceId`（`dtv1.card//IM_GROUP.{cid}` /
/// `dtv1.card//IM_ROBOT.{staffId}`）为 `(空间类别标记, 目标 id)`；
/// 非卡片空间 id 返回 `None`。
fn dingtalk_open_space_target(open_space_id: &str) -> Option<(&'static str, &str)> {
    for marker in ["IM_GROUP.", "IM_ROBOT."] {
        if let Some((_, id)) = open_space_id.split_once(marker) {
            if !id.is_empty() {
                return Some((marker.trim_end_matches('.'), id));
            }
        }
    }
    None
}

/// 飞书：WS 事件 payload（`event.message.content` 为 JSON 字符串）。
///
/// ```json
/// { "schema": "2.0", "header": { "event_type": "im.message.receive_v1" },
///   "event": { "sender": { "sender_id": { "open_id": "ou_...", "user_id": "..." },
///                           "tenant_key": "...", "sender_type": "user" },
///              "message": { "message_id": "om_...", "chat_id": "oc_...",
///                           "message_type": "text",
///                           "content": "{\"text\":\"...\"}",
///                           "root_id": "...", "parent_id": "..." } } }
/// ```
pub fn normalize_feishu_payload(payload: &Value) -> Result<InboundMessage, ChannelError> {
    let event = &payload["event"];
    // 机器人/应用自身的回包不入站
    if event["sender"]["sender_type"].as_str() == Some("app") {
        return Err(ChannelError::Unknown("skip feishu app message".into()));
    }
    let message = &event["message"];
    let message_id = required_str(message, "message_id")?;
    let chat_id = required_str(message, "chat_id")?;
    let msg_type = message["message_type"].as_str().unwrap_or("text");
    let conversation_kind = if chat_id.starts_with("oc_") {
        ConversationKind::Group
    } else {
        ConversationKind::Direct
    };
    let sender_id = event["sender"]["sender_id"]["open_id"]
        .as_str()
        .or_else(|| event["sender"]["sender_id"]["user_id"].as_str())
        .unwrap_or("")
        .to_string();
    let (content, message_kind) = extract_feishu_content(message, msg_type);
    // 纯媒体消息无文本正文：有 ava_attachments 时放行（说明文案由 server 层生成）。
    let has_media = payload["ava_attachments"]
        .as_array()
        .is_some_and(|a| !a.is_empty());
    if content.is_empty() && !has_media {
        return Err(ChannelError::Unknown("feishu empty content".into()));
    }
    // mentions 处理：正文保持原样（占位符 `@_user_N` 保留），映射行单独走
    // `mention_notes`（server 层拼入 is_meta 上下文，前端不渲染）；是否 @ 机器人
    // 由 mentions[].id.open_id 与适配器注入的 ava_bot_open_id 比对得出（结构化
    // 信号，覆盖图片/文件等无文本占位符的消息形态）。
    let mention_notes = feishu_mention_notes(message);
    let mentioned_me = payload["ava_bot_open_id"]
        .as_str()
        .map(|bot_id| {
            message["mentions"]
                .as_array()
                .map(|items| {
                    items.iter().any(|m| m["id"]["open_id"].as_str() == Some(bot_id))
                })
                .unwrap_or(false)
        })
        .unwrap_or(false);
    let root_id = message["root_id"]
        .as_str()
        .or_else(|| message["parent_id"].as_str())
        .filter(|s| !s.is_empty())
        .map(std::string::ToString::to_string);
    let mut msg = InboundMessage::new(
        ChannelKind::new(ChannelKind::FEISHU),
        "default",
        message_id,
        chat_id,
        conversation_kind,
        ChannelSender {
            id: sender_id,
            // 发送者姓名由适配器在 emit 前经 contact API 解析（见 feishu.rs
            // resolve_user_name）注入 raw 的 `ava_display_name`，此处读取填充。
            display_name: event["sender"]["ava_display_name"]
                .as_str()
                .map(std::string::ToString::to_string),
            tenant_id: event["sender"]["tenant_key"].as_str().map(std::string::ToString::to_string),
            raw: Some(event["sender"].clone()),
        },
        content,
        payload.clone(),
    );
    msg.message_kind = message_kind;
    msg.root_id = root_id;
    msg.wants_stream = true;
    msg.mention_notes = mention_notes;
    msg.mentioned_me = mentioned_me;
    push_ava_attachments(&mut msg, payload);
    Ok(msg)
}

/// 将适配器注入的 `ava_attachments` 数组归一化为入站附件（飞书/钉钉共用）。
///
/// `kind` 缺省按 mime 推断，最终回退图片；server 层将附件转为多模态输入块。
fn push_ava_attachments(msg: &mut InboundMessage, container: &Value) {
    let Some(items) = container["ava_attachments"].as_array() else {
        return;
    };
    for a in items {
        let Some(path) = a["path"].as_str() else { continue };
        if path.is_empty() {
            continue;
        }
        let mime = a["mime"].as_str().map(std::string::ToString::to_string);
        let kind = a["kind"]
            .as_str()
            .and_then(attachment_kind_from_str)
            .or_else(|| mime.as_deref().and_then(attachment_kind_from_mime))
            .unwrap_or(AttachmentKind::Image);
        msg.attachments.push(RemoteAttachment {
            kind,
            id: String::new(),
            name: a["name"]
                .as_str()
                .filter(|n| !n.is_empty())
                .map(str::to_string),
            mime_type: mime,
            size: None,
            local_path: Some(path.to_string()),
            raw: None,
        });
    }
}

/// `ava_attachments` 条目的 `kind` 字符串 → 附件类别。
fn attachment_kind_from_str(s: &str) -> Option<AttachmentKind> {
    match s {
        "image" => Some(AttachmentKind::Image),
        "audio" | "voice" => Some(AttachmentKind::Voice),
        "video" => Some(AttachmentKind::Video),
        "file" => Some(AttachmentKind::File),
        _ => None,
    }
}

/// MIME 类型 → 附件类别（`kind` 字段缺失时的推断兜底）。
fn attachment_kind_from_mime(mime: &str) -> Option<AttachmentKind> {
    if mime.starts_with("image/") {
        Some(AttachmentKind::Image)
    } else if mime.starts_with("audio/") {
        Some(AttachmentKind::Voice)
    } else if mime.starts_with("video/") {
        Some(AttachmentKind::Video)
    } else {
        None
    }
}

fn required_str<'a>(v: &'a Value, key: &str) -> Result<&'a str, ChannelError> {
    v[key].as_str().filter(|s| !s.is_empty()).ok_or_else(|| {
        ChannelError::Unknown(format!("missing non-empty field '{key}'"))
    })
}

fn extract_dingtalk_content(data: &Value, msg_type: &str) -> (String, MessageKind) {
    match msg_type {
        "text" => (
            data["text"]["content"].as_str().unwrap_or("").to_string(),
            MessageKind::Text,
        ),
        "richText" => {
            let mut full = String::new();
            if let Some(parts) = data["content"]["richText"].as_array() {
                for part in parts {
                    if let Some(text) = part["text"].as_str() {
                        full.push_str(text);
                    }
                }
            }
            (full, MessageKind::Text)
        }
        // 媒体本体经 ava_attachments 独立成条/与实际文本混排，无固定占位。
        "picture" => (String::new(), MessageKind::Image),
        "audio" => {
            // 语音消息官方已带 ASR 转写（recognition），有则直读进正文。
            let rec = data["content"]["recognition"].as_str().unwrap_or("").trim();
            if rec.is_empty() {
                ("[voice]".to_string(), MessageKind::Voice)
            } else {
                (rec.to_string(), MessageKind::Voice)
            }
        }
        "file" => (String::new(), MessageKind::File),
        "video" => (String::new(), MessageKind::Video),
        _ => (String::new(), MessageKind::Unknown),
    }
}

fn extract_feishu_content(message: &Value, msg_type: &str) -> (String, MessageKind) {
    // content 字段是 JSON 字符串，需二次解析
    let content: Value = message["content"]
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Null);
    match msg_type {
        "text" => (
            content["text"].as_str().unwrap_or("").to_string(),
            MessageKind::Text,
        ),
        "post" => {
            let mut full = String::new();
            let mut saw_image = false;
            let mut done = false;
            for cand in [content.clone(), content["post"].clone()] {
                let payloads: Vec<Value> = if cand["content"].is_array() {
                    vec![cand]
                } else {
                    cand.as_object()
                        .map(|m| m.values().cloned().collect())
                        .unwrap_or_default()
                };
                for p in payloads {
                    let Some(sections) = p["content"].as_array() else {
                        continue;
                    };
                    if let Some(t) = p["title"].as_str().filter(|s| !s.is_empty()) {
                        full.push_str(t);
                        full.push('\n');
                    }
                    for section in sections {
                        for node in section.as_array().into_iter().flatten() {
                            if let Some(text) = node["text"].as_str() {
                                full.push_str(text);
                            }
                            if node["tag"].as_str() == Some("at") {
                                if let Some(name) = node["user_name"].as_str() {
                                    full.push('@');
                                    full.push_str(name);
                                }
                            }
                            if node["tag"].as_str() == Some("img") {
                                saw_image = true;
                            }
                        }
                    }
                    done = true;
                    break;
                }
                if done {
                    break;
                }
            }
            if full.is_empty() && saw_image {
                // 纯图富文本：媒体本体经附件独立成条（post 内嵌图片已由适配器下载）。
                (String::new(), MessageKind::Image)
            } else if full.is_empty() {
                ("[post]".to_string(), MessageKind::Unknown)
            } else if saw_image {
                (full, MessageKind::Image)
            } else {
                (full, MessageKind::Text)
            }
        }
        "sticker" => ("[表情包]".to_string(), MessageKind::Image),
        // 媒体本体经 ava_attachments 独立成条/与实际文本混排，无固定占位。
        "image" => (String::new(), MessageKind::Image),
        "audio" => (String::new(), MessageKind::Voice),
        "file" => (String::new(), MessageKind::File),
        "media" => (String::new(), MessageKind::Video),
        // 未知类型兜底：以类型占位文本放行（不再因空内容丢消息——此前群聊/单聊
        // 发送图片等消息曾因此被整体丢弃，排障实证）。
        _ => (format!("[{msg_type}]"), MessageKind::Unknown),
    }
}

/// 构造飞书 mentions 映射行（server 层拼入 is_meta 上下文消息）。
///
/// 事件 `message.mentions[]` 携带 `{key: "@_user_N", name, id.open_id}`；
/// 原文仅含无语义占位符，映射行让模型知晓「占位符 → 姓名(open_id)」。
/// 无 mentions 时返回 None；open_id 缺失（如 @所有人）只列姓名。
fn feishu_mention_notes(message: &Value) -> Option<String> {
    let mentions = message["mentions"].as_array()?;
    let mut notes = String::new();
    for m in mentions {
        let Some(key) = m["key"].as_str().filter(|k| !k.is_empty()) else {
            continue;
        };
        let name = m["name"].as_str().unwrap_or("");
        match m["id"]["open_id"].as_str().filter(|v| !v.is_empty()) {
            Some(open_id) => notes.push_str(&format!("\n[提及] {key} = {name}({open_id})")),
            None => notes.push_str(&format!("\n[提及] {key} = {name}")),
        }
    }
    (!notes.is_empty()).then_some(notes)
}
// --- 事件监听与派发 ---

/// 启动渠道运行时：消费 `manager` 的原始事件通道与 `bus` 的入站/出站队列，
/// 完成「归一化 → 去重 → 会话锁 → 路由」与「出站 → 回复策略 → 适配器」。
pub async fn start_channel_runtime(
    manager: Arc<ChannelManager>,
    bus: Arc<ChannelBus>,
    router: Arc<dyn ChannelRouter>,
) {
    let Some(mut event_rx) = manager.take_event_receiver() else {
        return;
    };
    let Some(mut inbound_rx) = bus.take_receiver() else {
        return;
    };
    let dedup = DedupCache::default();
    let locks = ConversationLocks::new();
    let mut prune_interval = tokio::time::interval(Duration::from_secs(60));

    loop {
        tokio::select! {
            // 原始事件 → 归一化 → 入站队列
            Some((channel, payload)) = event_rx.recv() => {
                tracing::info!(channel = %channel, "runtime received raw event");
                match normalize(&channel, &payload) {
                    Ok(msg) => bus.publish_inbound(msg),
                    Err(e) => tracing::info!(channel = %channel, %e, "normalize payload skipped"),
                }
            }
            // 入站 → 去重 → 会话锁 → 路由
            Some(event) = inbound_rx.recv() => {
                match event {
                    ChannelEvent::Inbound(msg) => {
                        if dedup.check_and_mark(&msg.dedupe_key()) {
                            let key = msg.conversation_key();
                            // 会话锁（OwnedMutexGuard 持有 Arc，自动释放）
                            let _guard = locks.lock(&key).await;
                            router.dispatch_inbound(*msg).await;
                        }
                    }
                    ChannelEvent::Outbound(evt) => {
                        OutboundDispatcher::dispatch(&manager, *evt).await;
                    }
                }
            }
            _ = prune_interval.tick() => dedup.prune(),
        }
    }
}

// 出站投递：统一由 [`OutboundDispatcher`] 按事件语义调用适配器钩子。
// 见 [`crate::outbound`]——流式/typing/卡片等平台差异收敛在适配器内部。

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
