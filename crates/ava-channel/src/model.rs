//! 平台无关的消息模型与能力矩阵。
//!
//! 这些类型是 `ava-channel` 与上层（`ava-server` / 路由实现）之间的契约：
//! 各平台适配器把原始 payload 归一化为 [`InboundMessage`]，回复经
//! [`OutboundMessage`] 投递，能力差异由 [`ChannelCapabilities`] 描述。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// 渠道类型：以字符串标识的稳定平台名（如 `wechat` / `telegram` / `webhook`）。
///
/// 动态化后新增渠道无需修改本类型与任何 `match` 分支——平台差异全部收敛到
/// 对应适配器内部（`channel()` / 归一化 / 发送钩子）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChannelKind(pub String);

impl ChannelKind {
    /// 稳定平台名（用于去重键、会话键、配置读取与渠道路由）。
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// 已内建渠道名常量（新渠道用 `ChannelKind::new("...")` 即可，无需内建）。
    pub const WECHAT: &str = "wechat";
    pub const DINGTALK: &str = "dingtalk";
    pub const FEISHU: &str = "feishu";
    pub const TELEGRAM: &str = "telegram";
    pub const WEBHOOK: &str = "webhook";

    /// 平台名（借用）。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ChannelKind {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<String> for ChannelKind {
    fn from(s: String) -> Self {
        Self::new(s)
    }
}

impl std::fmt::Display for ChannelKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 会话类型：单聊 / 群聊 / 话题 / 未知。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationKind {
    Direct,
    Group,
    Topic,
    Unknown,
}

/// 消息内容类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Text,
    Image,
    Voice,
    File,
    Video,
    Card,
    Unknown,
}

/// 附件类型（用于 [`RemoteAttachment`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Image,
    Voice,
    File,
    Video,
    Unknown,
}

/// 发送者信息（平台归一化后）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelSender {
    pub id: String,
    pub display_name: Option<String>,
    pub tenant_id: Option<String>,
    pub raw: Option<Value>,
}

/// 远端附件（平台消息中的图片/文件等，需按需下载）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAttachment {
    pub kind: AttachmentKind,
    pub id: String,
    pub name: Option<String>,
    pub mime_type: Option<String>,
    pub size: Option<u64>,
    /// 本地文件路径（出站发送时使用；入站引用则为 `None`）。
    #[serde(default)]
    pub local_path: Option<String>,
    pub raw: Option<Value>,
}

impl RemoteAttachment {
    /// 构造一个指向本地文件的附件（供出站发送）。
    pub fn local(kind: AttachmentKind, path: impl Into<String>) -> Self {
        Self {
            kind,
            id: String::new(),
            name: None,
            mime_type: None,
            size: None,
            local_path: Some(path.into()),
            raw: None,
        }
    }
}

/// 归一化后的入站消息（平台无关）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboundMessage {
    pub id: String,
    pub channel: ChannelKind,
    pub account_id: String,
    pub external_message_id: String,
    pub external_conversation_id: String,
    pub conversation_kind: ConversationKind,
    pub sender: ChannelSender,
    pub content: String,
    pub message_kind: MessageKind,
    pub root_id: Option<String>,
    pub origin_message_id: Option<String>,
    pub session_key_override: Option<String>,
    pub wants_stream: bool,
    pub attachments: Vec<RemoteAttachment>,
    /// 提及映射行（渠道层生成，如 `[提及] @_user_1 = 张三(ou_x)`，多行换行分隔）。
    /// server 层将其拼入 is_meta 上下文消息：模型可见、前端不渲染，用户正文保持纯净。
    pub mention_notes: Option<String>,
    /// 该消息是否 @ 了机器人（结构化提及信号）。群聊 require_mention 判定使用，
    /// 覆盖图片/文件等无文本占位符的消息形态（文本匹配仅对含 text 的消息生效）。
    pub mentioned_me: bool,
    pub raw: Value,
    pub received_at: DateTime<Utc>,
}

impl InboundMessage {
    /// 构造文本入站消息（供归一化函数与测试使用）。
    // 字段逐一显式传入的构造器：8 个参数是入站消息模型的自然完整形态，
    // 折叠为参数结构体只会徒增一层间接，故对 lint 局部豁免。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        channel: ChannelKind,
        account_id: impl Into<String>,
        external_message_id: impl Into<String>,
        external_conversation_id: impl Into<String>,
        conversation_kind: ConversationKind,
        sender: ChannelSender,
        content: impl Into<String>,
        raw: Value,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            channel,
            account_id: account_id.into(),
            external_message_id: external_message_id.into(),
            external_conversation_id: external_conversation_id.into(),
            conversation_kind,
            sender,
            content: content.into(),
            message_kind: MessageKind::Text,
            root_id: None,
            origin_message_id: None,
            session_key_override: None,
            wants_stream: true,
            attachments: Vec::new(),
            mention_notes: None,
            mentioned_me: false,
            raw,
            received_at: Utc::now(),
        }
    }

    /// 会话锁键（channel+account+conversation+root）。
    pub fn conversation_key(&self) -> ConversationKey {
        ConversationKey::new(
            self.channel.clone(),
            self.account_id.clone(),
            self.external_conversation_id.clone(),
            self.root_id.clone(),
        )
    }

    /// 去重键：`channel:account:external_message_id`。
    pub fn dedupe_key(&self) -> String {
        format!(
            "{}:{}:{}",
            self.channel, self.account_id, self.external_message_id
        )
    }
}

/// 会话键：用于按会话粒度互斥处理。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationKey {
    pub channel: ChannelKind,
    pub account_id: String,
    pub external_conversation_id: String,
    pub root_id: Option<String>,
}

impl ConversationKey {
    pub fn new(
        channel: ChannelKind,
        account_id: impl Into<String>,
        external_conversation_id: impl Into<String>,
        root_id: Option<String>,
    ) -> Self {
        Self {
            channel,
            account_id: account_id.into(),
            external_conversation_id: external_conversation_id.into(),
            root_id,
        }
    }

    /// 会话字符串键（含话题根）。
    pub fn as_session_key(&self) -> String {
        match &self.root_id {
            Some(root_id) if !root_id.is_empty() => format!(
                "{}:{}:{}:{}",
                self.channel, self.account_id, self.external_conversation_id, root_id
            ),
            _ => format!(
                "{}:{}:{}",
                self.channel, self.account_id, self.external_conversation_id
            ),
        }
    }
}

/// 出站消息（Agent 回复）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundMessage {
    pub id: String,
    pub channel: ChannelKind,
    pub account_id: String,
    pub target_id: String,
    pub reply_to_message_id: Option<String>,
    pub content: String,
    pub message_kind: MessageKind,
    pub attachments: Vec<RemoteAttachment>,
    pub card: Option<Value>,
    pub raw: Option<Value>,
    pub created_at: DateTime<Utc>,
}

impl OutboundMessage {
    pub fn text(
        channel: ChannelKind,
        account_id: impl Into<String>,
        target_id: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            channel,
            account_id: account_id.into(),
            target_id: target_id.into(),
            reply_to_message_id: None,
            content: content.into(),
            message_kind: MessageKind::Text,
            attachments: Vec::new(),
            card: None,
            raw: None,
            created_at: Utc::now(),
        }
    }
}

/// 出站发送回执。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendReceipt {
    pub channel: ChannelKind,
    pub account_id: String,
    pub outbound_id: String,
    pub external_message_id: Option<String>,
    pub sent_at: DateTime<Utc>,
    pub raw: Option<Value>,
}

/// 平台能力矩阵：回复策略与工具注册的唯一依据。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelCapabilities {
    pub supports_text: bool,
    /// 是否支持 reply_to 语义（仅飞书原生支持，微信/钉钉忽略）。
    pub supports_reply: bool,
    pub supports_card: bool,
    pub supports_card_update: bool,
    pub supports_streaming_update: bool,
    pub supports_file_upload: bool,
    pub supports_media_download: bool,
    pub supports_typing: bool,
    pub supports_group_members: bool,
    pub supports_group_bots: bool,
    pub supports_topic: bool,
    pub max_text_length: Option<usize>,
}

/// 各平台能力预设。
impl ChannelCapabilities {
    /// 微信：仅单聊、支持 typing、文本上限 4000。
    pub fn wechat() -> Self {
        Self {
            supports_text: true,
            supports_file_upload: true,
            supports_media_download: true,
            supports_typing: true,
            max_text_length: Some(4_000),
            ..Self::default()
        }
    }

    /// 钉钉：支持卡片/流式/群聊、文本上限 20000。
    pub fn dingtalk() -> Self {
        Self {
            supports_text: true,
            supports_card: true,
            supports_card_update: true,
            supports_streaming_update: true,
            supports_file_upload: true,
            supports_media_download: true,
            supports_group_members: true,
            supports_group_bots: true,
            max_text_length: Some(20_000),
            ..Self::default()
        }
    }

    /// 飞书：支持卡片/流式/话题/群聊、文本上限 150000。
    pub fn feishu() -> Self {
        Self {
            supports_text: true,
            supports_card: true,
            supports_card_update: true,
            supports_streaming_update: true,
            supports_file_upload: true,
            supports_media_download: true,
            supports_group_members: true,
            supports_group_bots: true,
            supports_topic: true,
            max_text_length: Some(150_000),
            ..Self::default()
        }
    }
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
