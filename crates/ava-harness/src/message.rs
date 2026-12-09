//! Agent 层消息模型。
//!
//! 复用 `ava_providers` 的底层类型（[`ContentBlock`] / [`InputContentBlock`] /
//! [`Usage`]），不重复定义。TS 的 declaration merging 在 Rust 中以
//! `#[non_exhaustive]` enum + 显式 `Custom` 变体替代；`convert_to_llm` 钩子决定
//! `Custom` 的转换或过滤。

use ava_providers::{ContentBlock, InputContentBlock, ToolCall, Usage};
use serde::{Deserialize, Serialize};

/// 用户消息（文本 + 附件块）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserMessage {
    pub content: Vec<InputContentBlock>,
    /// 内部注入标记（对齐 claude-code `isMeta`）：消息进模型上下文、照常落盘，
    /// 但展示侧过滤不渲染为用户气泡。goal continuation / budget 收尾等
    /// 引擎自主注入的 steering 消息用。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub meta: bool,
    /// 队列溯源 id（steering/follow-up 入队条目 id；直接发送为 `None`）。
    /// 随消息本体走（返回即出队语义下 id 不丢），sink 发射 `InputInjected`
    /// / 落盘 `input_injected` journal 时消费，与 `InputQueued` 事件同源配对。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_id: Option<String>,
}

impl UserMessage {
    /// 纯文本用户消息。
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![InputContentBlock::Text { text: text.into() }],
            meta: false,
            queue_id: None,
        }
    }

    /// 纯文本内部注入消息（`meta = true`，展示侧不渲染）。
    pub fn meta_text(text: impl Into<String>) -> Self {
        Self {
            content: vec![InputContentBlock::Text { text: text.into() }],
            meta: true,
            queue_id: None,
        }
    }
}

/// 停止原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// 正常结束（end_turn / stop）。
    EndTurn,
    /// 模型请求工具调用。
    ToolUse,
    /// 输出因 token 上限被截断：整批工具调用判失败（参数可能残缺）。
    Length,
    /// 模型/传输失败（错误进流契约）。
    Error,
    /// 用户取消。
    Aborted,
}

impl StopReason {
    /// 从 provider 线协议的 stop_reason 字符串归一化；未知值回退为
    /// [`StopReason::EndTurn`]（对继续循环最安全的取值）。
    pub fn from_provider(raw: &str) -> Self {
        match raw {
            "end_turn" | "stop" | "stop_sequence" => StopReason::EndTurn,
            "tool_use" | "tool_calls" | "function_call" => StopReason::ToolUse,
            "max_tokens" | "length" => StopReason::Length,
            "error" => StopReason::Error,
            "aborted" => StopReason::Aborted,
            _ => StopReason::EndTurn,
        }
    }
}

/// assistant 消息：内容块 + 停止原因 + 用量。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantMessage {
    pub content: Vec<ContentBlock>,
    pub stop_reason: StopReason,
    /// `stop_reason` 为 `Error`/`Aborted` 时的错误描述（错误进流契约）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub model: String,
}

impl AssistantMessage {
    /// 空的流式起点消息。
    pub fn empty(model: impl Into<String>) -> Self {
        Self {
            content: Vec::new(),
            stop_reason: StopReason::EndTurn,
            error_message: None,
            usage: Usage::default(),
            model: model.into(),
        }
    }

    /// 纯文本 assistant 消息（测试与简单场景便捷构造）。
    pub fn text(model: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            content: vec![ContentBlock::Text { text: text.into() }],
            ..Self::empty(model)
        }
    }

    /// 错误收尾消息（错误进流契约）。
    pub fn error(model: impl Into<String>, message: impl Into<String>, aborted: bool) -> Self {
        Self {
            stop_reason: if aborted { StopReason::Aborted } else { StopReason::Error },
            error_message: Some(message.into()),
            ..Self::empty(model)
        }
    }

    /// 收集全部工具调用。
    pub fn tool_calls(&self) -> Vec<ToolCall> {
        self.content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolUse { id, name, input } => Some(ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    arguments: input.clone(),
                }),
                _ => None,
            })
            .collect()
    }
}

/// 工具结果消息。`content` 为块数组（文本与 [`ContentBlock::Image`] 图片混排）；
/// convert_to_llm 负责把 Image 块压平进
/// `ToolResultContentBlock.images` 下发。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultMessage {
    pub tool_call_id: String,
    pub tool_name: String,
    pub content: Vec<ContentBlock>,
    /// 给 UI/日志的结构化详情（不进 LLM 上下文，由 convert_to_llm 决定）。
    #[serde(default)]
    pub details: serde_json::Value,
    #[serde(default)]
    pub is_error: bool,
    /// 本结果引入的新工具名，随 transcript 落盘
    /// 保证重放一致性；`#[serde(default)]` 兼容历史 JSONL。
    #[serde(default)]
    pub added_tool_names: Vec<String>,
}

/// 应用自定义消息（UI-only 通知、artifact 等）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomMessage {
    pub kind: String,
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// Agent 层消息：LLM 可理解的三类 + 应用自定义消息。
///
/// `#[non_exhaustive]` 保留下游扩展能力；
/// 下游 match 需带通配分支。
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AgentMessage {
    User(UserMessage),
    Assistant(AssistantMessage),
    ToolResult(ToolResultMessage),
    Custom(CustomMessage),
}

impl AgentMessage {
    /// 便捷构造：纯文本用户消息。
    pub fn user_text(text: impl Into<String>) -> Self {
        AgentMessage::User(UserMessage::text(text))
    }

    /// 便捷构造：纯文本内部注入消息（`meta = true`，展示侧不渲染）。
    pub fn user_meta_text(text: impl Into<String>) -> Self {
        AgentMessage::User(UserMessage::meta_text(text))
    }
}

#[cfg(test)]
#[path = "message_tests.rs"]
mod tests;
