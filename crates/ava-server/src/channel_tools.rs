//! 渠道工具集：把渠道能力暴露为引擎可调用的 `Tool`。
//!
//! - [`ChannelSendTool`]：主动向已接入渠道（微信/钉钉/飞书）发送消息；
//! - [`ChannelInfoTool`]：查询群成员 / 用户详情 / 群详情（openclaw `feishu_chat`
//!   式聚合 action；渠道会话创建时绑定默认渠道与群 ID）。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_channel::manager::ChannelManager;
use ava_channel::model::{ChannelKind, OutboundMessage};
use ava_channel::router::ChannelSink;
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

/// 执行结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text {
            text: value.to_string(),
        }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 渠道名（工具参数字符串）→ [`ChannelKind`]。
fn parse_channel_kind(s: &str) -> Option<ChannelKind> {
    match s {
        "wechat" => Some(ChannelKind::new(ChannelKind::WECHAT)),
        "dingtalk" => Some(ChannelKind::new(ChannelKind::DINGTALK)),
        "feishu" => Some(ChannelKind::new(ChannelKind::FEISHU)),
        _ => None,
    }
}

/// 渠道出站发送工具：Agent 调用 `ChannelSend` 主动向渠道发消息。
///
/// 内部经 `ChannelSink` 端口投递，由运行时依据能力选回复策略发送。
pub struct ChannelSendTool {
    sink: Arc<dyn ChannelSink>,
}

impl ChannelSendTool {
    pub fn new(sink: Arc<dyn ChannelSink>) -> Self {
        Self { sink }
    }
}

impl AgentTool for ChannelSendTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ChannelSend".into(),
            description: Some(
                "向已接入的外部聊天渠道（wechat / dingtalk / feishu）发送一条消息。\
                 用于主动向用户推送结果或通知。channel 取值：wechat、dingtalk、feishu；\
                 target_id 为目标会话/群 ID（单聊为对方 ID，群聊为群 ID）；content 为消息文本；\
                 attachments 可选，为要发送的本地文件/图片路径列表（仅钉钉/飞书支持，微信不支持）。"
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "channel": {
                        "type": "string",
                        "enum": ["wechat", "dingtalk", "feishu"],
                        "description": "目标渠道"
                    },
                    "target_id": {
                        "type": "string",
                        "description": "目标会话/群 ID"
                    },
                    "content": {
                        "type": "string",
                        "description": "要发送的消息文本"
                    },
                    "attachments": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选：要发送的本地文件/图片路径列表（仅 dingtalk/feishu 支持）"
                    },
                    "reply_to_message_id": {
                        "type": "string",
                        "description": "可选：回复的源消息 ID（仅飞书原生支持 reply 语义）"
                    }
                },
                "required": ["channel", "target_id", "content"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("channel")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let sink = Arc::clone(&self.sink);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = run_send(&*sink, &arguments)
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

/// `ChannelSend` 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
async fn run_send(sink: &dyn ChannelSink, arguments: &Value) -> Result<Value, String> {
    let channel_str = arguments["channel"]
        .as_str()
        .ok_or_else(|| "缺少 channel".to_string())?;
    let channel =
        parse_channel_kind(channel_str).ok_or_else(|| format!("未知渠道: {channel_str}"))?;
    let target_id = arguments["target_id"]
        .as_str()
        .ok_or_else(|| "缺少 target_id".to_string())?;
    let content = arguments["content"]
        .as_str()
        .ok_or_else(|| "缺少 content".to_string())?;
    let reply_to = arguments["reply_to_message_id"]
        .as_str()
        .map(str::to_string);

    let attachments = arguments["attachments"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let p = v.as_str()?;
                    let kind = if is_image_path(p) {
                        ava_channel::model::AttachmentKind::Image
                    } else {
                        ava_channel::model::AttachmentKind::File
                    };
                    Some(ava_channel::model::RemoteAttachment::local(kind, p))
                })
                .collect()
        })
        .unwrap_or_default();

    let out = OutboundMessage {
        id: uuid::Uuid::new_v4().to_string(),
        channel: channel.clone(),
        account_id: "default".to_string(),
        target_id: target_id.to_string(),
        reply_to_message_id: reply_to,
        content: content.to_string(),
        message_kind: ava_channel::model::MessageKind::Text,
        attachments,
        card: None,
        raw: None,
        created_at: chrono::Utc::now(),
    };

    let receipt = sink
        .send(out)
        .await
        .map_err(|e| format!("渠道发送失败: {e}"))?;
    Ok(json!({
        "ok": true,
        "channel": channel.as_str(),
        "outboundId": receipt.outbound_id,
    }))
}

/// 依据扩展名判断是否为图片路径。
fn is_image_path(p: &str) -> bool {
    std::path::Path::new(p)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp"
            )
        })
        .unwrap_or(false)
}

/// 渠道信息查询工具（对齐 openclaw `feishu_chat` 的聚合 action 模式）：
/// `members`（群成员列表）/ `member_info`（用户详情）/ `chat_info`（群详情）。
///
/// 渠道会话创建时绑定默认渠道与群 ID（调用可不传 `channel` / `chat_id`）；
/// 桌面等未绑定场景需显式传参。返回载荷由各渠道适配器决定（飞书返回
/// `items[{member_id(open_id), name}]` / 用户字段 / 群基本信息）。
pub struct ChannelInfoTool {
    manager: Arc<ChannelManager>,
    /// 绑定的默认渠道（渠道会话创建时注入；未绑定为 None）。
    default_channel: Option<ChannelKind>,
    /// 绑定的默认群 ID（群聊会话创建时注入）。
    default_chat_id: Option<String>,
}

impl ChannelInfoTool {
    pub fn new(
        manager: Arc<ChannelManager>,
        default_channel: Option<ChannelKind>,
        default_chat_id: Option<String>,
    ) -> Self {
        Self {
            manager,
            default_channel,
            default_chat_id,
        }
    }

    fn resolve_channel(&self, args: &Value) -> Result<ChannelKind, String> {
        if let Some(s) = args["channel"].as_str() {
            return parse_channel_kind(s).ok_or_else(|| format!("未知渠道: {s}"));
        }
        self.default_channel
            .clone()
            .ok_or_else(|| "缺少 channel（当前会话未绑定渠道，请显式提供）".to_string())
    }

    fn resolve_chat_id(&self, args: &Value) -> Result<String, String> {
        if let Some(s) = args["chat_id"].as_str().filter(|s| !s.is_empty()) {
            return Ok(s.to_string());
        }
        self.default_chat_id
            .clone()
            .ok_or_else(|| "缺少 chat_id（当前会话未绑定群聊，请显式提供）".to_string())
    }
}

impl AgentTool for ChannelInfoTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ChannelInfo".into(),
            description: Some(
                "查询已接入聊天渠道（feishu / dingtalk / wechat）的会话信息。\
                 action=members：群成员列表（chat_id 可选，缺省为当前群；飞书返回 \
                 items[{member_id(open_id), name}]）；\
                 action=member_info：用户详情（member_id 必填，飞书为 open_id；返回\
                 姓名/邮箱/职位/部门等，字段按应用权限而定）；\
                 action=chat_info：群详情（chat_id 可选，缺省为当前群；返回群名/人数/群主等）。\
                 channel 可选，缺省为当前会话渠道。"
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["members", "member_info", "chat_info"],
                        "description": "查询动作"
                    },
                    "chat_id": {
                        "type": "string",
                        "description": "群 ID（可选，缺省为当前会话绑定的群）"
                    },
                    "member_id": {
                        "type": "string",
                        "description": "用户/成员 ID（action=member_info 时必填，飞书为 open_id，可从 members 结果获取）"
                    },
                    "channel": {
                        "type": "string",
                        "enum": ["feishu", "dingtalk", "wechat"],
                        "description": "渠道（可选，缺省为当前会话渠道）"
                    }
                },
                "required": ["action"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("channel")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl ChannelInfoTool {
    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, args: Value) -> Result<Value, String> {
        let channel = self.resolve_channel(&args)?;
        let adapter = self
            .manager
            .get_adapter(&channel)
            .ok_or_else(|| format!("渠道 {} 未启用", channel.as_str()))?;
        let action = args["action"].as_str().unwrap_or("");
        match action {
            "members" => {
                let chat_id = self.resolve_chat_id(&args)?;
                let data = adapter
                    .get_group_members(&chat_id)
                    .await
                    .map_err(|e| format!("查询群成员失败: {e}"))?;
                Ok(json!({
                    "ok": true,
                    "action": action,
                    "channel": channel.as_str(),
                    "chatId": chat_id,
                    "data": data,
                }))
            }
            "member_info" => {
                let member_id = args["member_id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("member_info 需要 member_id（飞书为 open_id）")?;
                let data = adapter
                    .get_user_info(member_id)
                    .await
                    .map_err(|e| format!("查询用户信息失败: {e}"))?;
                Ok(json!({
                    "ok": true,
                    "action": action,
                    "channel": channel.as_str(),
                    "memberId": member_id,
                    "data": data,
                }))
            }
            "chat_info" => {
                let chat_id = self.resolve_chat_id(&args)?;
                let data = adapter
                    .get_chat_info(&chat_id)
                    .await
                    .map_err(|e| format!("查询群详情失败: {e}"))?;
                Ok(json!({
                    "ok": true,
                    "action": action,
                    "channel": channel.as_str(),
                    "chatId": chat_id,
                    "data": data,
                }))
            }
            other => Err(format!("未知 action: {other}")),
        }
    }
}

#[cfg(test)]
#[path = "channel_tools_tests.rs"]
mod tests;
