//! 平台适配器契约：一个 [`ChannelAdapter`] 实现对应一个外部聊天平台。
//!
//! 实现方职责：建立长连接、接收入站事件并写入事件通道、实现出站发送原语。
//! 生命周期（start/stop）由 [`crate::ChannelManager`] 统一驱动。
//!
//! 契约设计遵循 ava 规范：**避免 `#[async_trait]` 与 `#[allow(async_fn_in_trait)]`**。
//! 本 trait 需作为 trait object 使用（[`crate::ChannelManager`] 以 `Arc<dyn ChannelAdapter>` 持有），
//! 而原生 RPITIT / `async fn` 在稳定版中都不具备 dyn 兼容性（Rust 1.93 实测 E0038），
//! 因此异步方法一律以**显式 boxed future**（`Pin<Box<dyn Future + Send + '_>>`）声明，
//! 即 `async_trait` 宏生成的手写等价形态，同时保留显式 `Send` 约束。
//!
//! **精简原则**：只强制核心方法（连接生命周期 + 发送文本）；流式（`send_delta` /
//! `send_end`）、typing（`send_typing`）、卡片（`send_card` / `update_card`）、
//! 工具状态行（`send_tool_status`）、回复语义（`reply_text`）与 @ 提及提取
//! （`extract_mentions`）全是**可选钩子**（默认 no-op / 降级），由适配器按需
//! 重写，平台差异收敛在适配器内部。

// 私有模块：流式卡片文本组合原语（thinking blockquote + 正文 + 工具状态行，
// 渠道无关），feishu_thinking / dingtalk_cardkit 共用。
mod compose;
pub mod dingtalk;
pub mod dingtalk_registration;
// 私有模块：钉钉 AI 卡片流式（建卡投放 + streaming 更新 + 降级状态机），仅供 dingtalk.rs 使用。
mod dingtalk_cardkit;
// 私有模块：钉钉 Stream 连接可靠性（注册/心跳/重连/去重），仅供 dingtalk.rs 使用。
mod dingtalk_stream;
// 私有模块：钉钉首响表情（🤔思考中 reply/recall），仅供 dingtalk.rs 使用。
mod dingtalk_emotion;
pub mod feishu;
pub mod feishu_registration;
// 私有模块：飞书 typing 表情回应（状态机 + HTTP），仅供 feishu.rs 内部使用。
mod feishu_typing;
// 私有模块：飞书思考流式预览（卡片状态 + blockquote 组合），仅供 feishu.rs 使用。
mod feishu_thinking;
// 私有模块：飞书 CardKit 流式卡片实体（端点封装 + 幂等供给器），仅供 feishu.rs 使用。
mod feishu_cardkit;
pub mod wechat;
pub mod wechat_cdn;

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;

// 复导出模型类型，供本模块与上层经 `crate::adapter` 统一导入。
pub use crate::model::{ChannelCapabilities, ChannelKind};
// 飞书扫码注册原语（OAuth Device Flow），供 server 侧注册状态机调用。
pub use feishu_registration::{Domain, RegisterBegin, RegisterPoll, TenantBrand};

/// 渠道事件发送器：适配器 → [`crate::ChannelManager`] 的入站事件桥接。
pub type ChannelEventTx = mpsc::UnboundedSender<(ChannelKind, Value)>;

/// 渠道事件接收器（管理器侧）。
pub type ChannelEventRx = mpsc::UnboundedReceiver<(ChannelKind, Value)>;

/// 跨线程共享的 [`ChannelEventTx`]：适配器内部持锁取用发送。
pub type SharedChannelEventTx = Arc<Mutex<Option<ChannelEventTx>>>;

/// 渠道层错误。
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("认证失败: {0}")]
    Auth(String),
    #[error("网络错误: {0}")]
    Network(String),
    #[error("平台错误: {0}")]
    Platform(String),
    #[error("配置错误: {0}")]
    Config(String),
    #[error("该平台不支持此操作")]
    Unsupported,
    #[error("未知错误: {0}")]
    Unknown(String),
}

/// 平台适配器契约。
///
/// - 事件通道：适配器只 `set_event_sender` 注入发送端，原始事件以
///   `(ChannelKind, serde_json::Value)` 形式发出，由运行时归一化后路由；
///   适配器不直接依赖路由层。
/// - 出站发送：核心只强制 `send_text`；流式 / typing / 卡片 / 回复语义均为
///   **可选钩子**（默认 no-op / 降级），由适配器按需重写——平台差异收敛在适配器内部，
///   统一出站分发器（[`crate::outbound::OutboundDispatcher`]）不做平台判断。
/// - 平台特有能力（如微信 typing、媒体下载）经 `as_any()` 由上层按需 downcast。
pub trait ChannelAdapter: Send + Sync + 'static {
    /// 平台标识。
    fn channel(&self) -> ChannelKind;

    /// 能力矩阵。
    fn capabilities(&self) -> ChannelCapabilities;

    /// 启动连接并开始监听入站事件。
    fn start(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>>;

    /// 停止连接。
    fn stop(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>>;

    /// 测试连接（凭据校验）。
    fn test_connection(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>>;

    /// 发送纯文本，返回平台消息 ID（核心必须实现）。
    ///
    /// 多借用参数统一绑定单一生命周期 `'a`，使 boxed future 可安全捕获
    /// `&self` 与各 `&str` 参数（多个不同省略生命周期会导致 `'_` 无法确定）。
    fn send_text<'a>(
        &'a self,
        target_id: &'a str,
        content: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>>;

    /// 注入入站事件发送端（由 ChannelManager 在 start 前调用）。
    fn set_event_sender(&self, tx: mpsc::UnboundedSender<(ChannelKind, Value)>);

    /// 平台特有方法逃生通道（各适配器返回 `self`，供上层按具体类型 downcast）。
    fn as_any(&self) -> &dyn Any;

    // --- 可选钩子（默认 no-op / 降级，平台按需重写） ---

    /// 流式增量：支持流式输出的平台重写此方法。
    fn send_delta<'a>(
        &'a self,
        _target_id: &'a str,
        _text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { Ok(()) })
    }

    /// 流式结束：发送最终文本（默认降级为 `send_text`）。
    fn send_end<'a>(
        &'a self,
        target_id: &'a str,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.send_text(target_id, text).await })
    }

    /// typing 指示（支持 typing 的平台重写，如微信）。
    fn send_typing<'a>(
        &'a self,
        _target_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { Ok(()) })
    }

    /// 在入站消息上挂 typing 表情回应（可选钩子；最佳努力，失败不阻塞出站流）。
    ///
    /// 与 [`Self::send_typing`]（微信 ilink 语义）不同，本钩子面向「在用户
    /// 原始消息上加 Typing emoji reaction」的平台（飞书）。实现方预期：
    /// 按 `target_id` 去重——同一目标已有进行中的回应时跳过（重复加会触发
    /// 用户推送），失败后本回合内熔断不再重试；由
    /// [`crate::outbound::OutboundDispatcher`] 在首个流式增量时调用。
    fn add_typing_reaction<'a>(
        &'a self,
        _target_id: &'a str,
        _message_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { Ok(()) })
    }

    /// 移除 typing 表情回应（可选钩子；幂等，无状态 / 未成功添加时静默成功）。
    ///
    /// 实现方预期：清理 [`Self::add_typing_reaction`] 的状态并删除平台侧
    /// reaction；一轮结束时由 [`crate::outbound::OutboundDispatcher`] 在
    /// `TurnEnd` 处调用（唯一移除点，最终 Message 分支无需重复处理）。
    fn remove_typing_reaction<'a>(
        &'a self,
        _target_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { Ok(()) })
    }

    /// 思考流增量（display-only；可选钩子，默认 no-op）。
    ///
    /// 实现方预期：累积思考文本并渲染到流式卡片（如飞书 blockquote
    /// 「💭 Thinking」区块），与 [`Self::send_delta`] 的正文增量共存于
    /// 同一张卡片；一轮结束时随 `clear_stream_state` 一并清理。
    /// display-only：思考内容不得写入会话持久化内容。
    fn send_reasoning_delta<'a>(
        &'a self,
        _target_id: &'a str,
        _text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { Ok(()) })
    }

    /// 工具状态行更新（可选钩子；默认未消费）。
    ///
    /// 实现方预期：目标已有进行中的流式卡片时，将工具活动并入卡片状态行
    /// （单行替换式：开始 `{emoji} {tool}: {args摘要}`，完成回落
    /// `{emoji} {tool}`）并立即刷新（绕过节流），返回 `true`（已消费）；
    /// 无卡片（未建卡/建卡失败）返回 `false`，由
    /// [`crate::outbound::OutboundDispatcher`] 维持独立文本反馈（存量行为，
    /// 非失败兜底）。装饰性元数据：刷新失败仅记日志，不影响主流程。
    fn send_tool_status<'a>(
        &'a self,
        _target_id: &'a str,
        _tool_name: &'a str,
        _args: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move { false })
    }

    /// 回复指定消息（reply_to 语义；默认不支持）。
    fn reply_text<'a>(
        &'a self,
        _message_id: &'a str,
        _content: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move { Err(ChannelError::Unsupported) })
    }

    /// 发送卡片（不支持卡片的平台降级为文本）。
    fn send_card<'a>(
        &'a self,
        target_id: &'a str,
        card: Value,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let text = card
                .get("text")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| serde_json::to_string(&card).unwrap_or_default());
            self.send_text(target_id, &text).await
        })
    }

    /// 更新已发卡片（流式；默认 no-op）。
    fn update_card<'a>(
        &'a self,
        _message_id: &'a str,
        _card: Value,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { Ok(()) })
    }

    /// 清理流式状态（一轮结束 / 兜底；默认 no-op）。
    ///
    /// [`crate::outbound::OutboundDispatcher`] 在遇到 `TurnEnd` 时调用，
    /// 供实现卡片流式的适配器清理进行中的流式卡片状态，避免残留。
    fn clear_stream_state<'a>(
        &'a self,
        _target_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { Ok(()) })
    }

    /// 从原始 payload 提取「@机器人」提及（可选；默认返回空）。
    fn extract_mentions(&self, _raw: &Value) -> Vec<String> {
        Vec::new()
    }

    /// 发送文件（可选，默认不支持）。
    fn send_file<'a>(
        &'a self,
        _target_id: &'a str,
        _file_path: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move { Err(ChannelError::Unsupported) })
    }

    /// 群成员（可选，默认不支持）。
    fn get_group_members<'a>(
        &'a self,
        _group_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move { Err(ChannelError::Unsupported) })
    }

    /// 群机器人（可选，默认不支持）。
    fn get_group_bots<'a>(
        &'a self,
        _group_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move { Err(ChannelError::Unsupported) })
    }

    /// 用户详情（可选，默认不支持）。
    ///
    /// `user_id` 为平台侧用户标识（飞书为 open_id）；返回平台用户信息载荷
    /// （姓名/邮箱/职位/部门等，字段按应用权限而定），供渠道会话的查询工具使用。
    fn get_user_info<'a>(
        &'a self,
        _user_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move { Err(ChannelError::Unsupported) })
    }

    /// 群详情（可选，默认不支持）。
    ///
    /// 返回群基本信息载荷（群名/描述/人数/群主等），供渠道会话的查询工具使用。
    fn get_chat_info<'a>(
        &'a self,
        _chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move { Err(ChannelError::Unsupported) })
    }
}

/// 各渠道的启停/凭据配置。
///
/// 敏感字段（token / app_secret / client_secret）仅存于 `secrets.json`，
/// 非敏感字段（开关、app_id / client_id、base_url）可随平台配置下发。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelConfig {
    #[serde(default)]
    pub wechat: Option<WechatConfig>,
    #[serde(default)]
    pub dingtalk: Option<DingTalkConfig>,
    #[serde(default)]
    pub feishu: Option<FeishuConfig>,
    /// 允许触发响应的发送者 ID 白名单（空 = 允许所有）。
    #[serde(default)]
    pub allowlist: Vec<String>,
    /// 群聊是否要求 @ 机器人（或显式指令前缀）才响应。
    #[serde(default)]
    pub require_mention: bool,
    /// 响应触发指令前缀（如 `!` / `/`），require_mention 时与 @ 二选一。
    #[serde(default)]
    pub command_prefix: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WechatConfig {
    #[serde(default)]
    pub is_enabled: bool,
    /// 形如 `xxx@im.bot:yyy` 的 ilinkai 机器人 token。
    pub token: Option<String>,
    #[serde(default = "default_wechat_base_url")]
    pub base_url: Option<String>,
    /// 登录成功后分配的 ilink 用户 ID（typing 等接口需要，非敏感）。
    #[serde(default)]
    pub ilink_user_id: Option<String>,
}

fn default_wechat_base_url() -> Option<String> {
    Some("https://ilinkai.weixin.qq.com".to_string())
}

/// 钉钉回复载体（AI 卡片 / markdown / 纯文本）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DingTalkReplyMode {
    /// AI 卡片（默认）：流式全量帧上屏，最终回复收尾进卡（官方模板，无需自建）。
    #[default]
    Aicard,
    /// markdown 消息直发（无流式）。
    Markdown,
    /// 纯文本直发（无流式）。
    Text,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DingTalkConfig {
    pub client_id: String,
    /// 敏感字段，仅存于 `secrets.json`；config 中恒为空，由 secrets 注入。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub is_enabled: bool,
    /// AI 卡片模板 ID（卡片平台自建覆盖）；缺省/空 = 官方内置 AI 卡片模板
    ///（无需自建）。前置：应用需具备
    /// `Card.Instance.Write` + `Card.Streaming.Write` 权限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_card_template_id: Option<String>,
    /// 自建 AI 卡片模板正文流式变量名（默认官方模板 `msgContent` /
    /// 自建 `content`，须与模板配置一致）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_card_content_key: Option<String>,
    /// 单聊回复载体（默认 AI 卡片）。
    #[serde(default)]
    pub reply_mode_direct: DingTalkReplyMode,
    /// 群聊回复载体（默认 AI 卡片）。
    #[serde(default)]
    pub reply_mode_group: DingTalkReplyMode,
    /// 流式帧开关：false = 建卡但不发流式帧，最终回复一次性写入（settle-once）。
    #[serde(default = "default_true")]
    pub streaming_enabled: bool,
    /// 流式全量帧刷新最小间隔（ms）。
    #[serde(default = "default_stream_throttle_ms")]
    pub stream_throttle_ms: u64,
    /// 单卡字符上限，超出滚动新卡接续。
    #[serde(default = "default_max_card_chars")]
    pub max_card_chars: usize,
    /// markdown 直发标题（含卡片收尾失败降级 markdown 的兜底）。
    #[serde(default = "default_markdown_title")]
    pub markdown_title: String,
    /// 首响表情回应开关（🤔 思考中，完成后 recall；供表情模块消费）。
    #[serde(default = "default_true")]
    pub emotion_first_response: bool,
    /// 跨重启去重缓存落盘路径覆盖：`None` = 适配器默认按全局数据根解析
    ///（`<AVA_HOME>/channels/dingtalk/seen_{client_id}.json`）。上层装配时
    /// 注入用户分区路径，实现渠道数据按登录账号隔离。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_path: Option<std::path::PathBuf>,
}

fn default_true() -> bool {
    true
}

fn default_stream_throttle_ms() -> u64 {
    500
}

fn default_max_card_chars() -> usize {
    15_000
}

fn default_markdown_title() -> String {
    "Ava".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeishuConfig {
    pub app_id: String,
    /// 敏感字段，仅存于 `secrets.json`；config 中恒为空，由 secrets 注入。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_secret: Option<String>,
    #[serde(default)]
    pub is_enabled: bool,
    /// 思考流式预览模式：`stream`（默认）把思考增量渲染进流式卡片，
    /// `off` 在渠道 sink 侧直接丢弃（不进出站总线）。
    #[serde(default)]
    pub reasoning_preview: ReasoningPreview,
    /// CardKit 流式卡片 header 标题：None（默认）不渲染 header，
    /// 配置后建卡时顶层加蓝色模板标题（仅 CardKit 路径）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_title: Option<String>,
}

/// 思考流式预览模式（流式渲染 / 关闭二态）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningPreview {
    /// 思考增量流入流式卡片（blockquote 区块 + 正文）。
    #[default]
    Stream,
    /// 丢弃思考增量（display-only 事件不进渠道出站流）。
    Off,
}

/// 流式卡片内容上限（UTF-8 字节）；超长文本截断，避免触发平台限额。
pub(crate) const STREAM_CARD_MAX_TEXT: usize = 3_000;

/// 构造「标题 + 正文」的通用流式卡片（飞书 interactive / 钉钉 sampleMarkdown 兼容形态）。
pub(crate) fn build_stream_card(channel: &ChannelKind, text: &str) -> Value {
    let content = truncate_utf8(text, STREAM_CARD_MAX_TEXT);
    if channel.as_str() == ChannelKind::FEISHU {
        json!({
            "config": { "wide_screen_mode": true },
            "header": {
                "template": "blue",
                "title": { "tag": "plain_text", "content": "Ava" },
            },
            "elements": [
                { "tag": "markdown", "content": content },
            ],
        })
    } else {
        json!({ "title": "Ava", "text": content })
    }
}

/// 按 UTF-8 字符边界截断到最大字节数。
pub(crate) fn truncate_utf8(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut idx = max;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    if idx == 0 {
        return String::new();
    }
    s[..idx].to_string()
}

/// 按魔数嗅探图片 MIME（资源 API 不返回 Content-Type）。
pub(crate) fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF8") {
        Some("image/gif")
    } else if bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// 按文件名扩展名推断文件附件 `(mime, ext)`；未知类型回退通用二进制。
pub(crate) fn file_mime_ext(file_name: &str) -> (String, String) {
    let ext = file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "bin".to_string());
    let mime = match ext.as_str() {
        "pdf" => "application/pdf",
        "doc" | "docx" => "application/msword",
        "xls" | "xlsx" | "csv" => "application/vnd.ms-excel",
        "ppt" | "pptx" => "application/vnd.ms-powerpoint",
        "zip" => "application/zip",
        "rar" => "application/vnd.rar",
        "7z" => "application/x-7z-compressed",
        "txt" | "md" => "text/plain",
        "json" => "application/json",
        "mp3" | "wav" => "audio/mpeg",
        _ => "application/octet-stream",
    };
    (mime.to_string(), ext)
}
