//! 消息工具 — send_message / inbox。
//!
//! `SendMessageTool`：向某邮箱/队友/用户发送消息。
//! `InboxTool`：轮询本智能体的未读消息。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};
use crate::tools::ToolMetadata;

use crate::agents::bus::{id_token, InboxKind, MessageBus};

/// 执行结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
pub(crate) fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text { text: value.to_string() }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// SendMessageTool — 发送消息。
pub struct SendMessageTool {
    bus: Arc<MessageBus>,
    from: String,
}

impl SendMessageTool {
    pub fn new(bus: Arc<MessageBus>, from: impl Into<String>) -> Self {
        Self { bus, from: from.into() }
    }

    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let to = arguments.get("to").and_then(Value::as_str).ok_or("SendMessage: missing to")?;
        let title = arguments.get("title").and_then(Value::as_str).ok_or("SendMessage: missing title")?;
        let body = arguments.get("body").and_then(Value::as_str).ok_or("SendMessage: missing body")?;
        let kind = match arguments.get("kind").and_then(Value::as_str).unwrap_or("message") {
            "question" => InboxKind::Question,
            "approval" => InboxKind::Approval,
            "notification" => InboxKind::Notification,
            _ => InboxKind::Message,
        };
        let id = self.bus.send(to, kind, &self.from, title, body);
        Ok(json!({ "message_id": id, "token": id_token(&id) }))
    }
}

impl AgentTool for SendMessageTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SendMessage".into(),
            description: Some(
                "Send a message to another agent's inbox or to the user. Returns the message id, \
                 which can be embedded to correlate a reply."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "to": { "type": "string", "description": "Target agent_id or 'user'." },
                    "title": { "type": "string" },
                    "body": { "type": "string" },
                    "kind": { "type": "string", "enum": ["message", "question", "approval", "notification"] }
                },
                "required": ["to", "title", "body"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: false, category: "agent".into() }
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

/// InboxTool — 轮询未读消息。
pub struct InboxTool {
    bus: Arc<MessageBus>,
    agent_id: String,
}

impl InboxTool {
    pub fn new(bus: Arc<MessageBus>, agent_id: impl Into<String>) -> Self {
        Self { bus, agent_id: agent_id.into() }
    }

    async fn run(&self, arguments: Value) -> Result<Value, String> {
        // 解析消息（可选）。
        if let Some(r) = arguments.get("resolve").and_then(Value::as_str) {
            if let Some((id, resolution)) = r.split_once(':') {
                self.bus.resolve(id, resolution);
            }
        }
        let items = self.bus.poll(&self.agent_id);
        let list: Vec<Value> = items
            .iter()
            .map(|i| json!({
                "id": i.id,
                "from": i.from,
                "kind": i.kind,
                "title": i.title,
                "body": i.body,
            }))
            .collect();
        Ok(json!({ "messages": list }))
    }
}

impl AgentTool for InboxTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "Inbox".into(),
            description: Some(
                "Poll the current agent's inbox for pending messages. Returns and clears pending \
                 messages; each carries its id for correlation."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "resolve": { "type": "string", "description": "Optional 'messageId:resolution' to resolve a message." }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata { risk_level: "low".into(), requires_approval: false, category: "agent".into() }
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